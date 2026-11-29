//! # aos-kernel
//!
//! Single responsibility: run a request's task graph to completion — DAG scheduling, concurrency
//! limits, budgets, routing and escalation, retries, re-planning — wiring planner, router, context
//! assembler, harness, verifier, store and bus together.
//!
//! Invariants: every state change is an event appended before it takes effect; a node is never
//! running twice at once; escalation starts a fresh session; spend never exceeds the request budget.
#![forbid(unsafe_code)]

use aos_core::{BoxFuture, Budget, RequestId, SessionId};
use serde::{Deserialize, Serialize};

/// Errors of aos-kernel.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The operation is not implemented yet (M0 stub).
    #[error("not implemented yet: {0}")]
    Unimplemented(&'static str),
}

/// Result alias for aos-kernel.
pub type Result<T> = std::result::Result<T, Error>;

/// Kernel configuration. Invariant: `max_concurrency >= 1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KernelConfig {
    /// Maximum node attempts running at once.
    pub max_concurrency: usize,
    /// Default request budget.
    pub default_budget: Budget,
}

/// The AOS kernel.
pub trait Kernel: Send + Sync {
    /// Accepts a request and starts planning it.
    fn submit<'a>(&'a self, text: &'a str, budget: Budget) -> BoxFuture<'a, Result<RequestId>>;
    /// Resumes a session from its last event (after a crash or on another worker).
    fn wake<'a>(&'a self, session: &'a SessionId) -> BoxFuture<'a, Result<()>>;
    /// Cancels a request; running attempts are stopped and their sandboxes destroyed.
    fn cancel<'a>(&'a self, request: &'a RequestId) -> BoxFuture<'a, Result<()>>;
}
