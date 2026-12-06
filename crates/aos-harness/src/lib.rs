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
    #[error(transparent)]
    Store(#[from] aos_store::Error),
    #[error(transparent)]
    Model(#[from] aos_model::Error),
    /// The event log violates a session invariant at `seq`.
    #[error("corrupt session log at seq {seq}: {reason}")]
    CorruptLog { seq: u64, reason: &'static str },
    #[error("session already exists: {0}")]
    SessionExists(SessionId),
    #[error("session not found: {0}")]
    SessionNotFound(SessionId),
    #[error("session already completed: {0}")]
    AlreadyCompleted(SessionId),
    #[error("resume config mismatch: {0}")]
    ConfigMismatch(&'static str),
    #[error("invalid attempt spec: {0}")]
    InvalidSpec(&'static str),
    /// An event or message could not be encoded as JSON.
    #[error("cannot encode {0}")]
    Encode(&'static str),
    #[error("checkpoint failed: {0}")]
    Checkpoint(String),
}

pub mod agent;
pub mod approval;
pub mod cancel;
pub mod checkpoint;
pub mod state;

pub use agent::{AgentLoop, RunOutcome, RunSpec};
pub use cancel::CancelToken;
pub use checkpoint::Checkpointer;

/// Result alias for aos-harness.
pub type Result<T> = std::result::Result<T, Error>;

/// Everything an attempt needs. Invariant: `session` is fresh for each attempt (escalation never
/// reuses a conversation) (unchecked).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttemptSpec {
    pub session: SessionId,
    pub attempt: AttemptId,
    pub node: TaskNode,
    pub choice: ModelChoice,
    pub context: ContextPack,
    /// Failure reason of the previous attempt, if this is an escalation.
    pub previous_failure: Option<String>,
}

/// How an attempt ended. Invariant: `spend` covers every model call of the attempt (unchecked).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttemptOutcome {
    /// Whether the model ended its turn normally (as opposed to a budget or turn limit).
    pub completed: bool,
    pub summary: String,
    pub spend: Spend,
}

/// Runs node attempts.
pub trait Harness: Send + Sync {
    /// Runs (or resumes, if the session log is non-empty) one attempt.
    fn run(&self, spec: AttemptSpec) -> BoxFuture<'_, Result<AttemptOutcome>>;
}
