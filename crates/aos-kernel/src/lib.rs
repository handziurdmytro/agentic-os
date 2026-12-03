#![forbid(unsafe_code)]

use aos_core::{BoxFuture, Budget, RequestId, SessionId};
use serde::{Deserialize, Serialize};

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("not implemented yet: {0}")]
    Unimplemented(&'static str),
}

pub type Result<T> = std::result::Result<T, Error>;

/// Invariant: `max_concurrency >= 1` (unchecked).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KernelConfig {
    pub max_concurrency: usize,
    pub default_budget: Budget,
}

/// Every state change is an event appended before it takes effect; a node never runs twice at
/// once; escalation starts a fresh session; spend never exceeds the request budget (unchecked).
pub trait Kernel: Send + Sync {
    fn submit<'a>(&'a self, text: &'a str, budget: Budget) -> BoxFuture<'a, Result<RequestId>>;
    /// Resumes a session from its last event, after a crash or on another worker (unchecked).
    fn wake<'a>(&'a self, session: &'a SessionId) -> BoxFuture<'a, Result<()>>;
    /// Stops running attempts and destroys their sandboxes (unchecked).
    fn cancel<'a>(&'a self, request: &'a RequestId) -> BoxFuture<'a, Result<()>>;
}
