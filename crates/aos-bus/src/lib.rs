//! # aos-bus
//!
//! Single responsibility: move work items and notifications between kernel and workers. In-process
//! now; NATS JetStream in M7, behind [`Bus`]. The bus carries pointers (session/node ids); state
//! lives in the event log, never only on the bus.
//!
//! Invariants: delivery is at-least-once; consumers are idempotent; an un-acked message is
//! redelivered after its ack deadline.
#![forbid(unsafe_code)]

use aos_core::BoxFuture;
use serde::{Deserialize, Serialize};

/// Errors of aos-bus.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The operation is not implemented yet (M0 stub).
    #[error("not implemented yet: {0}")]
    Unimplemented(&'static str),
}

/// Result alias for aos-bus.
pub type Result<T> = std::result::Result<T, Error>;

/// One bus message. Invariant: `payload` is small (ids and metadata), never a transcript.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BusMessage {
    /// Broker-assigned id used for acks.
    pub id: String,
    /// Subject, e.g. `nodes.ready`.
    pub subject: String,
    /// JSON payload.
    pub payload: Vec<u8>,
}

/// Pull-based work queue and notification bus.
pub trait Bus: Send + Sync {
    /// Publishes a message (the `id` field is ignored and assigned by the bus).
    fn publish(&self, message: BusMessage) -> BoxFuture<'_, Result<()>>;
    /// Pulls up to `max` messages from `subject`.
    fn pull<'a>(&'a self, subject: &'a str, max: usize) -> BoxFuture<'a, Result<Vec<BusMessage>>>;
    /// Acknowledges a pulled message so it is not redelivered.
    fn ack<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<()>>;
}
