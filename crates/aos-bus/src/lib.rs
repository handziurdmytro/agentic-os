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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BusMessage {
    pub id: String,
    pub subject: String,
    pub payload: Vec<u8>,
}

pub trait Bus: Send + Sync {
    fn publish(&self, message: BusMessage) -> BoxFuture<'_, Result<()>>;
    fn pull<'a>(&'a self, subject: &'a str, max: usize) -> BoxFuture<'a, Result<Vec<BusMessage>>>;
    fn ack<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<()>>;
}
