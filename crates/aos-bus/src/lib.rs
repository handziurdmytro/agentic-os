#![forbid(unsafe_code)]

mod memory;
#[cfg(feature = "nats")]
mod nats;
#[cfg(test)]
mod suite;

use std::time::Duration;

use aos_core::BoxFuture;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

pub use memory::InMemoryBus;
#[cfg(feature = "nats")]
pub use nats::JetStreamBus;

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("bus connect failed: {0}")]
    Connect(String),
    #[error("bus publish failed: {0}")]
    Publish(String),
    #[error("subject {0} is reserved for dead letters and cannot be published to")]
    ReservedSubject(String),
    #[error("bus retire failed: {0}")]
    Retire(String),
    #[error("bus pull failed: {0}")]
    Pull(String),
    #[error("bus ack failed: {0}")]
    Ack(String),
    #[error("bus payload decode failed: {0}")]
    Decode(String),
    #[error("unknown delivery id: {0}")]
    NotFound(String),
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BusMessage {
    pub id: String,
    pub subject: String,
    pub payload: Vec<u8>,
}

impl BusMessage {
    pub fn json<T: Serialize>(
        id: impl Into<String>,
        subject: impl Into<String>,
        value: &T,
    ) -> Result<Self> {
        let payload = serde_json::to_vec(value).map_err(|e| Error::Publish(e.to_string()))?;
        Ok(Self {
            id: id.into(),
            subject: subject.into(),
            payload,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delivery {
    pub message: BusMessage,
    pub delivery_id: String,
    pub attempt: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BusConfig {
    pub max_deliveries: u32,
    pub dedupe_window: Duration,
}

impl Default for BusConfig {
    fn default() -> Self {
        Self {
            max_deliveries: 5,
            dedupe_window: Duration::from_secs(120),
        }
    }
}

pub fn dead_subject(subject: &str) -> String {
    format!("{subject}.dead")
}

pub fn is_dead_subject(subject: &str) -> bool {
    subject.ends_with(".dead")
}

pub(crate) fn reject_reserved(subject: &str) -> Result<()> {
    if is_dead_subject(subject) {
        return Err(Error::ReservedSubject(subject.to_string()));
    }
    Ok(())
}

pub fn decode_json<T: DeserializeOwned>(message: &BusMessage) -> Result<T> {
    serde_json::from_slice(&message.payload).map_err(|e| Error::Decode(e.to_string()))
}

pub async fn publish_json<T: Serialize>(
    bus: &dyn Bus,
    id: &str,
    subject: &str,
    value: &T,
) -> Result<()> {
    bus.publish(BusMessage::json(id, subject, value)?).await
}

pub trait Bus: Send + Sync {
    fn publish(&self, message: BusMessage) -> BoxFuture<'_, Result<()>>;
    fn pull<'a>(
        &'a self,
        subject: &'a str,
        max: usize,
        lease: Duration,
    ) -> BoxFuture<'a, Result<Vec<Delivery>>>;
    fn ack<'a>(&'a self, delivery_id: &'a str) -> BoxFuture<'a, Result<()>>;
    fn nak<'a>(&'a self, delivery_id: &'a str, delay: Duration) -> BoxFuture<'a, Result<()>>;
    fn extend<'a>(&'a self, delivery_id: &'a str) -> BoxFuture<'a, Result<()>>;
    fn retire<'a>(&'a self, _subject: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(async { Ok(()) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_helpers_round_trip() {
        let msg = BusMessage::json("m1", "s", &vec![1u32, 2]).unwrap();
        assert_eq!(decode_json::<Vec<u32>>(&msg).unwrap(), vec![1, 2]);
        let bad = BusMessage {
            id: "x".into(),
            subject: "s".into(),
            payload: b"nope".to_vec(),
        };
        assert!(matches!(
            decode_json::<Vec<u32>>(&bad),
            Err(Error::Decode(_))
        ));
    }

    #[test]
    fn dead_subject_appends_suffix() {
        assert_eq!(dead_subject("aos.work"), "aos.work.dead");
    }
}
