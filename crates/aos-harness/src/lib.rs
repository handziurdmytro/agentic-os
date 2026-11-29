//! # aos-harness
//!
//! Single responsibility: the stateless agent loop for one node attempt — model call → tool
//! dispatch → events, until the model ends its turn or a budget is hit.
//!
//! Invariants: all state lives in the event log (a harness can be killed and the attempt resumed
//! from the last event on any worker); one attempt = one conversation on one [`ModelChoice`];
//! tools and top-level effort never change inside it; prompt layout is system → tools → first user
//! message (context pack) → conversation, with cache breakpoints after tools and at the latest message.
#![forbid(unsafe_code)]

use aos_context::ContextPack;
use aos_core::{AttemptId, BoxFuture, ModelChoice, SessionId, Spend, TaskNode};
use serde::{Deserialize, Serialize};

/// Errors of aos-harness.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The operation is not implemented yet (M0 stub).
    #[error("not implemented yet: {0}")]
    Unimplemented(&'static str),
}

/// Result alias for aos-harness.
pub type Result<T> = std::result::Result<T, Error>;

/// Everything an attempt needs. Invariant: `session` is fresh for each attempt (escalation never
/// reuses a conversation).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttemptSpec {
    /// Session log for this attempt.
    pub session: SessionId,
    /// Attempt id.
    pub attempt: AttemptId,
    /// The node.
    pub node: TaskNode,
    /// Model configuration.
    pub choice: ModelChoice,
    /// First user message.
    pub context: ContextPack,
    /// Failure reason of the previous attempt, if this is an escalation.
    pub previous_failure: Option<String>,
}

/// How an attempt ended. Invariant: `spend` covers every model call of the attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttemptOutcome {
    /// Whether the model ended its turn normally (as opposed to a budget or turn limit).
    pub completed: bool,
    /// The model's final summary.
    pub summary: String,
    /// Tokens and cost.
    pub spend: Spend,
}

/// Runs node attempts.
pub trait Harness: Send + Sync {
    /// Runs (or resumes, if the session log is non-empty) one attempt.
    fn run(&self, spec: AttemptSpec) -> BoxFuture<'_, Result<AttemptOutcome>>;
}
