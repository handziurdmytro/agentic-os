#![forbid(unsafe_code)]

use aos_core::BoxFuture;
use serde::{Deserialize, Serialize};

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("not implemented yet: {0}")]
    Unimplemented(&'static str),
}

pub type Result<T> = std::result::Result<T, Error>;

/// Invariant: `payload` is small (ids and metadata), never a transcript (unchecked).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BusMessage {
    /// Assigned by the broker and used for acks.
    pub id: String,
    pub subject: String,
    pub payload: Vec<u8>,
}

/// Delivery is at-least-once: an un-acked message is redelivered after its ack deadline, so
/// consumers must be idempotent (unchecked).
pub trait Bus: Send + Sync {
    /// The `id` field is ignored and assigned by the bus (unchecked).
    fn publish(&self, message: BusMessage) -> BoxFuture<'_, Result<()>>;
    fn pull<'a>(&'a self, subject: &'a str, max: usize) -> BoxFuture<'a, Result<Vec<BusMessage>>>;
    /// Stops redelivery of the message (unchecked).
    fn ack<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<()>>;
}
