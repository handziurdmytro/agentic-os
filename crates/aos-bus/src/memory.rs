use std::collections::HashMap;
use std::time::Duration;

use aos_core::BoxFuture;
use tokio::sync::Mutex;
use tokio::time::Instant;

use crate::{Bus, BusConfig, BusMessage, Delivery, Error, Result, dead_subject};

enum State {
    Ready {
        at: Instant,
    },
    Leased {
        delivery_id: String,
        until: Instant,
        lease: Duration,
    },
}

struct Entry {
    message: BusMessage,
    deliveries: u32,
    state: State,
}

#[derive(Default)]
struct Inner {
    queues: HashMap<String, Vec<Entry>>,
    seen: HashMap<String, Instant>,
    counter: u64,
}

pub struct InMemoryBus {
    config: BusConfig,
    inner: Mutex<Inner>,
}

impl Default for InMemoryBus {
    fn default() -> Self {
        Self::new(BusConfig::default())
    }
}

impl InMemoryBus {
    pub fn new(config: BusConfig) -> Self {
        Self {
            config,
            inner: Mutex::new(Inner::default()),
        }
    }

    fn reap(&self, inner: &mut Inner, now: Instant) {
        let mut dead = Vec::new();
        for (subject, queue) in inner.queues.iter_mut() {
            let mut i = 0;
            while i < queue.len() {
                let expired =
                    matches!(&queue[i].state, State::Leased { until, .. } if *until <= now);
                if expired {
                    if queue[i].deliveries >= self.config.max_deliveries {
                        dead.push((subject.clone(), queue.remove(i)));
                        continue;
                    }
                    queue[i].state = State::Ready { at: now };
                }
                i += 1;
            }
        }
        for (subject, entry) in dead {
            Self::bury(inner, &subject, entry, now);
        }
    }

    fn bury(inner: &mut Inner, subject: &str, entry: Entry, now: Instant) {
        let mut message = entry.message;
        message.subject = dead_subject(subject);
        inner
            .queues
            .entry(message.subject.clone())
            .or_default()
            .push(Entry {
                message,
                deliveries: 0,
                state: State::Ready { at: now },
            });
    }

    fn locate(inner: &Inner, delivery_id: &str) -> Option<(String, usize)> {
        inner.queues.iter().find_map(|(subject, queue)| {
            queue
                .iter()
                .position(|e| matches!(&e.state, State::Leased { delivery_id: d, .. } if d == delivery_id))
                .map(|i| (subject.clone(), i))
        })
    }
}

impl Bus for InMemoryBus {
    fn publish(&self, message: BusMessage) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move {
            crate::reject_reserved(&message.subject)?;
            let now = Instant::now();
            let mut inner = self.inner.lock().await;
            let window = self.config.dedupe_window;
            inner.seen.retain(|_, at| now.duration_since(*at) < window);
            if inner.seen.contains_key(&message.id) {
                return Ok(());
            }
            inner.seen.insert(message.id.clone(), now);
            inner
                .queues
                .entry(message.subject.clone())
                .or_default()
                .push(Entry {
                    message,
                    deliveries: 0,
                    state: State::Ready { at: now },
                });
            Ok(())
        })
    }

    fn pull<'a>(
        &'a self,
        subject: &'a str,
        max: usize,
        lease: Duration,
    ) -> BoxFuture<'a, Result<Vec<Delivery>>> {
        Box::pin(async move {
            let now = Instant::now();
            let mut inner = self.inner.lock().await;
            self.reap(&mut inner, now);
            let mut counter = inner.counter;
            let mut out = Vec::new();
            if let Some(queue) = inner.queues.get_mut(subject) {
                for entry in queue.iter_mut() {
                    if out.len() >= max {
                        break;
                    }
                    if !matches!(&entry.state, State::Ready { at } if *at <= now) {
                        continue;
                    }
                    counter += 1;
                    let delivery_id = format!("mem-{counter}");
                    entry.deliveries += 1;
                    entry.state = State::Leased {
                        delivery_id: delivery_id.clone(),
                        until: now + lease,
                        lease,
                    };
                    out.push(Delivery {
                        message: entry.message.clone(),
                        delivery_id,
                        attempt: entry.deliveries,
                    });
                }
            }
            inner.counter = counter;
            Ok(out)
        })
    }

    fn ack<'a>(&'a self, delivery_id: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let mut inner = self.inner.lock().await;
            self.reap(&mut inner, Instant::now());
            let (subject, i) = Self::locate(&inner, delivery_id)
                .ok_or_else(|| Error::NotFound(delivery_id.to_string()))?;
            if let Some(queue) = inner.queues.get_mut(&subject) {
                queue.remove(i);
            }
            Ok(())
        })
    }

    fn nak<'a>(&'a self, delivery_id: &'a str, delay: Duration) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let now = Instant::now();
            let mut inner = self.inner.lock().await;
            self.reap(&mut inner, now);
            let (subject, i) = Self::locate(&inner, delivery_id)
                .ok_or_else(|| Error::NotFound(delivery_id.to_string()))?;
            let exhausted = inner
                .queues
                .get(&subject)
                .is_some_and(|q| q[i].deliveries >= self.config.max_deliveries);
            if exhausted {
                if let Some(queue) = inner.queues.get_mut(&subject) {
                    let entry = queue.remove(i);
                    Self::bury(&mut inner, &subject, entry, now);
                }
            } else if let Some(queue) = inner.queues.get_mut(&subject) {
                queue[i].state = State::Ready { at: now + delay };
            }
            Ok(())
        })
    }

    fn extend<'a>(&'a self, delivery_id: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let now = Instant::now();
            let mut inner = self.inner.lock().await;
            self.reap(&mut inner, now);
            let (subject, i) = Self::locate(&inner, delivery_id)
                .ok_or_else(|| Error::NotFound(delivery_id.to_string()))?;
            if let Some(queue) = inner.queues.get_mut(&subject)
                && let State::Leased { until, lease, .. } = &mut queue[i].state
            {
                *until = now + *lease;
            }
            Ok(())
        })
    }

    fn retire<'a>(&'a self, subject: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let mut inner = self.inner.lock().await;
            inner.queues.remove(subject);
            inner.queues.remove(&dead_subject(subject));
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::suite;

    fn bus() -> InMemoryBus {
        InMemoryBus::new(suite::config())
    }

    #[tokio::test(start_paused = true)]
    async fn fifo_per_subject() {
        suite::fifo_per_subject(&bus(), "aos.test.fifo").await;
    }

    #[tokio::test(start_paused = true)]
    async fn ack_stops_redelivery() {
        suite::ack_stops_redelivery(&bus(), "aos.test.ack").await;
    }

    #[tokio::test(start_paused = true)]
    async fn lease_expiry_redelivers() {
        suite::lease_expiry_redelivers(&bus(), "aos.test.expiry").await;
    }

    #[tokio::test(start_paused = true)]
    async fn nak_delays_redelivery() {
        suite::nak_delays_redelivery(&bus(), "aos.test.nak").await;
    }

    #[tokio::test(start_paused = true)]
    async fn extend_keeps_lease() {
        suite::extend_keeps_lease(&bus(), "aos.test.extend").await;
    }

    #[tokio::test(start_paused = true)]
    async fn max_deliveries_goes_to_dead_letter() {
        suite::max_deliveries_goes_to_dead_letter(&bus(), "aos.test.poison").await;
    }

    #[tokio::test(start_paused = true)]
    async fn expiry_after_max_deliveries_goes_to_dead_letter() {
        let bus = bus();
        let subject = "aos.test.deadexp";
        suite::publish(&bus, "m1", subject).await;
        for _ in 0..suite::MAX {
            assert_eq!(bus.pull(subject, 1, suite::LEASE).await.unwrap().len(), 1);
            tokio::time::sleep(suite::LEASE * 2).await;
        }
        assert!(bus.pull(subject, 1, suite::LEASE).await.unwrap().is_empty());
        let dead = bus
            .pull(&dead_subject(subject), 1, suite::LEASE)
            .await
            .unwrap();
        assert_eq!(dead.len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn publishing_to_a_dead_subject_is_rejected() {
        suite::publishing_to_a_dead_subject_is_rejected(&bus(), "aos.test.reserved").await;
    }

    #[tokio::test(start_paused = true)]
    async fn retire_drops_the_queue_so_subjects_do_not_pile_up() {
        let bus = bus();
        for n in 0..20 {
            let subject = format!("aos.test.results.r{n}");
            suite::publish(&bus, &format!("m{n}"), &subject).await;
            let got = bus.pull(&subject, 1, suite::LEASE).await.unwrap();
            bus.ack(&got[0].delivery_id).await.unwrap();
            bus.retire(&subject).await.unwrap();
        }
        assert_eq!(bus.inner.lock().await.queues.len(), 0);
        suite::publish(&bus, "again", "aos.test.results.r0").await;
        assert_eq!(bus.inner.lock().await.queues.len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn retire_of_an_unknown_subject_is_fine() {
        bus().retire("aos.test.nothing").await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn duplicate_id_is_dropped() {
        suite::duplicate_id_is_dropped(&bus(), "aos.test.dup").await;
    }

    #[tokio::test(start_paused = true)]
    async fn duplicate_id_allowed_after_window() {
        let bus = bus();
        let subject = "aos.test.dupwin";
        suite::publish(&bus, "m1", subject).await;
        let first = bus.pull(subject, 1, suite::LEASE).await.unwrap();
        bus.ack(&first[0].delivery_id).await.unwrap();
        tokio::time::sleep(BusConfig::default().dedupe_window + suite::LEASE).await;
        suite::publish(&bus, "m1", subject).await;
        assert_eq!(bus.pull(subject, 1, suite::LEASE).await.unwrap().len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn two_consumers_never_share_a_message() {
        suite::two_consumers_never_share_a_message(&bus(), "aos.test.two").await;
    }

    #[tokio::test(start_paused = true)]
    async fn unknown_delivery_id_is_not_found() {
        suite::unknown_delivery_id_is_not_found(&bus()).await;
    }
}
