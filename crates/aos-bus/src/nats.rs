use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use aos_core::BoxFuture;
use async_nats::HeaderMap;
use async_nats::jetstream::consumer::{AckPolicy, PullConsumer, pull};
use async_nats::jetstream::message::AckKind;
use async_nats::jetstream::stream::{Config as StreamConfig, RetentionPolicy};
use async_nats::jetstream::{self, Context};
use futures_util::StreamExt;

use crate::{Bus, BusConfig, BusMessage, Delivery, Error, Result, dead_subject};

const ID_HEADER: &str = "Aos-Msg-Id";
const FETCH_EXPIRES: Duration = Duration::from_millis(400);

pub fn redact_url(url: &str) -> String {
    match userinfo(url) {
        Some(info) => url.replacen(info, "***", 1),
        None => url.to_string(),
    }
}

fn userinfo(url: &str) -> Option<&str> {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let authority = rest.split(['/', '?']).next()?;
    let (info, _) = authority.rsplit_once('@')?;
    Some(info)
}

fn redact_text(text: &str, url: &str) -> String {
    match userinfo(url) {
        Some(info) if !info.is_empty() => text.replace(info, "***"),
        _ => text.to_string(),
    }
}

fn consumer_name(subject: &str) -> String {
    subject.replace(['.', '*', '>'], "_")
}

pub struct JetStreamBus {
    js: Context,
    stream: String,
    config: BusConfig,
    consumers: tokio::sync::Mutex<HashMap<String, PullConsumer>>,
    pending: Mutex<HashMap<String, jetstream::Message>>,
    counter: AtomicU64,
}

impl JetStreamBus {
    pub async fn connect(url: &str, prefix: &str, config: BusConfig) -> Result<Self> {
        let client = async_nats::connect(url).await.map_err(|e| {
            Error::Connect(format!(
                "{}: {}",
                redact_url(url),
                redact_text(&e.to_string(), url)
            ))
        })?;
        let js = jetstream::new(client);
        let stream = format!(
            "AOS_{}",
            prefix.to_uppercase().replace(['.', '*', '>'], "_")
        );
        js.get_or_create_stream(StreamConfig {
            name: stream.clone(),
            subjects: vec![format!("{prefix}.>")],
            retention: RetentionPolicy::WorkQueue,
            duplicate_window: config.dedupe_window,
            ..Default::default()
        })
        .await
        .map_err(|e| {
            Error::Connect(format!(
                "{}: {}",
                redact_url(url),
                redact_text(&e.to_string(), url)
            ))
        })?;
        Ok(Self {
            js,
            stream,
            config,
            consumers: tokio::sync::Mutex::new(HashMap::new()),
            pending: Mutex::new(HashMap::new()),
            counter: AtomicU64::new(0),
        })
    }

    async fn consumer(&self, subject: &str, lease: Duration) -> Result<PullConsumer> {
        let mut consumers = self.consumers.lock().await;
        if let Some(c) = consumers.get(subject) {
            return Ok(c.clone());
        }
        let name = consumer_name(subject);
        let stream = self
            .js
            .get_stream(&self.stream)
            .await
            .map_err(|e| Error::Pull(e.to_string()))?;
        let is_dead = subject.ends_with(".dead");
        let max_deliver = if is_dead {
            -1
        } else {
            i64::from(self.config.max_deliveries) + 1
        };
        let consumer = stream
            .get_or_create_consumer(
                &name,
                pull::Config {
                    durable_name: Some(name.clone()),
                    filter_subject: subject.to_string(),
                    ack_policy: AckPolicy::Explicit,
                    ack_wait: lease,
                    max_deliver,
                    ..Default::default()
                },
            )
            .await
            .map_err(|e| Error::Pull(e.to_string()))?;
        consumers.insert(subject.to_string(), consumer.clone());
        Ok(consumer)
    }

    fn take(&self, delivery_id: &str) -> Result<jetstream::Message> {
        self.pending
            .lock()
            .map_err(|_| Error::Ack("pending map poisoned".into()))?
            .remove(delivery_id)
            .ok_or_else(|| Error::NotFound(delivery_id.to_string()))
    }

    fn peek(&self, delivery_id: &str) -> Result<jetstream::Message> {
        self.pending
            .lock()
            .map_err(|_| Error::Ack("pending map poisoned".into()))?
            .get(delivery_id)
            .cloned()
            .ok_or_else(|| Error::NotFound(delivery_id.to_string()))
    }

    async fn bury(&self, msg: &jetstream::Message, id: &str) -> Result<()> {
        let mut headers = HeaderMap::new();
        headers.insert("Nats-Msg-Id", format!("{id}.dead"));
        headers.insert(ID_HEADER, id);
        let subject = dead_subject(msg.subject.as_str());
        self.js
            .publish_with_headers(subject, headers, msg.payload.clone())
            .await
            .map_err(|e| Error::Publish(e.to_string()))?
            .await
            .map_err(|e| Error::Publish(e.to_string()))?;
        msg.double_ack()
            .await
            .map_err(|e| Error::Ack(e.to_string()))
    }
}

impl Bus for JetStreamBus {
    fn publish(&self, message: BusMessage) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move {
            crate::reject_reserved(&message.subject)?;
            let mut headers = HeaderMap::new();
            headers.insert("Nats-Msg-Id", message.id.as_str());
            headers.insert(ID_HEADER, message.id.as_str());
            self.js
                .publish_with_headers(message.subject, headers, message.payload.into())
                .await
                .map_err(|e| Error::Publish(e.to_string()))?
                .await
                .map_err(|e| Error::Publish(e.to_string()))?;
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
            let consumer = self.consumer(subject, lease).await?;
            let mut batch = consumer
                .fetch()
                .max_messages(max)
                .expires(FETCH_EXPIRES)
                .messages()
                .await
                .map_err(|e| Error::Pull(e.to_string()))?;
            let mut out = Vec::new();
            let mut seen = HashSet::new();
            while let Some(item) = batch.next().await {
                let msg = item.map_err(|e| Error::Pull(e.to_string()))?;
                let info = msg.info().map_err(|e| Error::Pull(e.to_string()))?;
                let attempt = u32::try_from(info.delivered).unwrap_or(u32::MAX);
                let id = msg
                    .headers
                    .as_ref()
                    .and_then(|h| h.get(ID_HEADER))
                    .map(|v| v.as_str().to_string())
                    .unwrap_or_default();
                if !subject.ends_with(".dead") && attempt > self.config.max_deliveries {
                    self.bury(&msg, &id).await?;
                    continue;
                }
                if !seen.insert(info.stream_sequence) {
                    continue;
                }
                let delivery_id = format!("js-{}", self.counter.fetch_add(1, Ordering::Relaxed));
                let message = BusMessage {
                    id,
                    subject: msg.subject.to_string(),
                    payload: msg.payload.to_vec(),
                };
                self.pending
                    .lock()
                    .map_err(|_| Error::Pull("pending map poisoned".into()))?
                    .insert(delivery_id.clone(), msg);
                out.push(Delivery {
                    message,
                    delivery_id,
                    attempt,
                });
            }
            Ok(out)
        })
    }

    fn ack<'a>(&'a self, delivery_id: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let msg = self.take(delivery_id)?;
            msg.double_ack()
                .await
                .map_err(|e| Error::Ack(e.to_string()))
        })
    }

    fn nak<'a>(&'a self, delivery_id: &'a str, delay: Duration) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let msg = self.take(delivery_id)?;
            msg.ack_with(AckKind::Nak(Some(delay)))
                .await
                .map_err(|e| Error::Ack(e.to_string()))
        })
    }

    fn extend<'a>(&'a self, delivery_id: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let msg = self.peek(delivery_id)?;
            msg.ack_with(AckKind::Progress)
                .await
                .map_err(|e| Error::Ack(e.to_string()))
        })
    }

    fn retire<'a>(&'a self, subject: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let mut consumers = self.consumers.lock().await;
            let stream = self
                .js
                .get_stream(&self.stream)
                .await
                .map_err(|e| Error::Retire(e.to_string()))?;
            for s in [subject.to_string(), dead_subject(subject)] {
                consumers.remove(&s);
                let name = consumer_name(&s);
                if stream.get_consumer::<pull::Config>(&name).await.is_ok() {
                    stream
                        .delete_consumer(&name)
                        .await
                        .map_err(|e| Error::Retire(e.to_string()))?;
                }
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::suite;

    #[test]
    fn redacts_credentials() {
        assert_eq!(
            redact_url("nats://user:secret@host:4222"),
            "nats://***@host:4222"
        );
        assert_eq!(redact_url("nats://host:4222"), "nats://host:4222");
        assert_eq!(
            redact_text(
                "dial user:secret@host failed",
                "nats://user:secret@host:4222"
            ),
            "dial ***@host failed"
        );
    }

    #[tokio::test]
    async fn connect_error_never_leaks_password() {
        let err = JetStreamBus::connect(
            "nats://user:hunter2@127.0.0.1:1",
            "aos",
            BusConfig::default(),
        )
        .await
        .err()
        .map(|e| e.to_string())
        .unwrap_or_default();
        assert!(!err.contains("hunter2"), "{err}");
    }

    async fn live(name: &str) -> Option<(JetStreamBus, String)> {
        let Ok(url) = std::env::var("AOS_TEST_NATS_URL") else {
            println!("skip {name}: AOS_TEST_NATS_URL not set");
            return None;
        };
        let bus = JetStreamBus::connect(&url, "aos", suite::config())
            .await
            .unwrap();
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        Some((bus, format!("aos.test.{name}{nonce}")))
    }

    #[tokio::test]
    async fn jetstream_suite() {
        let Some((bus, s)) = live("suite").await else {
            return;
        };
        suite::fifo_per_subject(&bus, &format!("{s}.fifo")).await;
        suite::ack_stops_redelivery(&bus, &format!("{s}.ack")).await;
        suite::lease_expiry_redelivers(&bus, &format!("{s}.expiry")).await;
        suite::nak_delays_redelivery(&bus, &format!("{s}.nak")).await;
        suite::extend_keeps_lease(&bus, &format!("{s}.extend")).await;
        suite::max_deliveries_goes_to_dead_letter(&bus, &format!("{s}.poison")).await;
        suite::duplicate_id_is_dropped(&bus, &format!("{s}.dup")).await;
        suite::two_consumers_never_share_a_message(&bus, &format!("{s}.two")).await;
        suite::unknown_delivery_id_is_not_found(&bus).await;
        suite::publishing_to_a_dead_subject_is_rejected(&bus, &format!("{s}.reserved")).await;
    }

    #[tokio::test]
    async fn jetstream_retire_deletes_the_consumer() {
        let Some((bus, s)) = live("retire").await else {
            return;
        };
        let subject = format!("{s}.results");
        suite::publish(&bus, &format!("{s}-1"), &subject).await;
        let got = bus.pull(&subject, 1, suite::LEASE).await.unwrap();
        bus.ack(&got[0].delivery_id).await.unwrap();
        let stream = bus.js.get_stream(&bus.stream).await.unwrap();
        let name = consumer_name(&subject);
        assert!(stream.get_consumer::<pull::Config>(&name).await.is_ok());
        bus.retire(&subject).await.unwrap();
        assert!(stream.get_consumer::<pull::Config>(&name).await.is_err());
        assert!(bus.consumers.lock().await.get(&subject).is_none());
        bus.retire(&subject).await.unwrap();
        suite::publish(&bus, &format!("{s}-2"), &subject).await;
        assert_eq!(bus.pull(&subject, 1, suite::LEASE).await.unwrap().len(), 1);
    }
}
