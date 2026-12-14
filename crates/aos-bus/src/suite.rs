use std::time::Duration;

use crate::{Bus, BusConfig, BusMessage, dead_subject};

pub const LEASE: Duration = Duration::from_secs(1);
pub const MAX: u32 = 3;

pub fn config() -> BusConfig {
    BusConfig {
        max_deliveries: MAX,
        ..BusConfig::default()
    }
}

pub async fn publish(bus: &dyn Bus, id: &str, subject: &str) {
    let msg = BusMessage {
        id: id.to_string(),
        subject: subject.to_string(),
        payload: id.as_bytes().to_vec(),
    };
    bus.publish(msg).await.unwrap();
}

pub async fn fifo_per_subject(bus: &dyn Bus, subject: &str) {
    for id in ["a", "b", "c"] {
        publish(bus, &format!("{subject}-{id}"), subject).await;
    }
    let got = bus.pull(subject, 10, LEASE).await.unwrap();
    let ids: Vec<_> = got.iter().map(|d| d.message.id.clone()).collect();
    assert_eq!(
        ids,
        vec![
            format!("{subject}-a"),
            format!("{subject}-b"),
            format!("{subject}-c")
        ]
    );
    assert!(got.iter().all(|d| d.attempt == 1));
}

pub async fn ack_stops_redelivery(bus: &dyn Bus, subject: &str) {
    publish(bus, &format!("{subject}-1"), subject).await;
    let got = bus.pull(subject, 1, LEASE).await.unwrap();
    assert_eq!(got.len(), 1);
    bus.ack(&got[0].delivery_id).await.unwrap();
    tokio::time::sleep(LEASE * 3).await;
    assert!(bus.pull(subject, 1, LEASE).await.unwrap().is_empty());
}

pub async fn lease_expiry_redelivers(bus: &dyn Bus, subject: &str) {
    publish(bus, &format!("{subject}-1"), subject).await;
    let first = bus.pull(subject, 1, LEASE).await.unwrap();
    assert_eq!(first[0].attempt, 1);
    assert!(bus.pull(subject, 1, LEASE).await.unwrap().is_empty());
    tokio::time::sleep(LEASE * 2).await;
    let second = bus.pull(subject, 1, LEASE).await.unwrap();
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].message.id, first[0].message.id);
    assert_eq!(second[0].attempt, 2);
}

pub async fn nak_delays_redelivery(bus: &dyn Bus, subject: &str) {
    publish(bus, &format!("{subject}-1"), subject).await;
    let first = bus.pull(subject, 1, LEASE).await.unwrap();
    bus.nak(&first[0].delivery_id, LEASE * 2).await.unwrap();
    assert!(bus.pull(subject, 1, LEASE).await.unwrap().is_empty());
    tokio::time::sleep(LEASE * 3).await;
    let second = bus.pull(subject, 1, LEASE).await.unwrap();
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].attempt, 2);
}

pub async fn extend_keeps_lease(bus: &dyn Bus, subject: &str) {
    publish(bus, &format!("{subject}-1"), subject).await;
    let first = bus.pull(subject, 1, LEASE * 2).await.unwrap();
    tokio::time::sleep(LEASE).await;
    bus.extend(&first[0].delivery_id).await.unwrap();
    tokio::time::sleep(LEASE + LEASE / 2).await;
    assert!(bus.pull(subject, 1, LEASE).await.unwrap().is_empty());
    tokio::time::sleep(LEASE * 2).await;
    let again = bus.pull(subject, 1, LEASE).await.unwrap();
    assert_eq!(again.len(), 1);
    assert_eq!(again[0].attempt, 2);
}

pub async fn max_deliveries_goes_to_dead_letter(bus: &dyn Bus, subject: &str) {
    let id = format!("{subject}-1");
    publish(bus, &id, subject).await;
    for attempt in 1..=MAX {
        let got = bus.pull(subject, 1, LEASE).await.unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].attempt, attempt);
        bus.nak(&got[0].delivery_id, Duration::ZERO).await.unwrap();
    }
    assert!(bus.pull(subject, 1, LEASE).await.unwrap().is_empty());
    let dead = bus.pull(&dead_subject(subject), 1, LEASE).await.unwrap();
    assert_eq!(dead.len(), 1);
    assert_eq!(dead[0].message.payload, id.as_bytes());
}

pub async fn duplicate_id_is_dropped(bus: &dyn Bus, subject: &str) {
    let id = format!("{subject}-1");
    publish(bus, &id, subject).await;
    publish(bus, &id, subject).await;
    let got = bus.pull(subject, 10, LEASE).await.unwrap();
    assert_eq!(got.len(), 1);
}

pub async fn two_consumers_never_share_a_message(bus: &dyn Bus, subject: &str) {
    publish(bus, &format!("{subject}-1"), subject).await;
    let (a, b) = tokio::join!(bus.pull(subject, 1, LEASE), bus.pull(subject, 1, LEASE));
    assert_eq!(a.unwrap().len() + b.unwrap().len(), 1);
}

pub async fn unknown_delivery_id_is_not_found(bus: &dyn Bus) {
    let err = bus.ack("no-such-delivery").await.unwrap_err();
    assert!(matches!(err, crate::Error::NotFound(_)));
}

pub async fn publishing_to_a_dead_subject_is_rejected(bus: &dyn Bus, subject: &str) {
    let dead = dead_subject(subject);
    let msg = BusMessage {
        id: format!("{subject}-x"),
        subject: dead.clone(),
        payload: b"x".to_vec(),
    };
    let err = bus.publish(msg).await.unwrap_err();
    assert!(matches!(err, crate::Error::ReservedSubject(_)));
    assert!(bus.pull(&dead, 1, LEASE).await.unwrap().is_empty());
}
