#![forbid(unsafe_code)]

use aos_context::ContextPack;
use aos_core::{AttemptId, BoxFuture, ModelChoice, SessionId, Spend, TaskNode};
use serde::{Deserialize, Serialize};

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("not implemented yet: {0}")]
    Unimplemented(&'static str),
    #[error(transparent)]
    Store(#[from] aos_store::Error),
    #[error(transparent)]
    Model(#[from] aos_model::Error),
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
    #[error("cannot encode {0}")]
    Encode(&'static str),
    #[error("checkpoint failed: {0}")]
    Checkpoint(String),
    #[error("session cannot take a user message: {0}")]
    CannotContinue(&'static str),
}

pub mod agent;
pub mod approval;
pub mod cancel;
pub mod checkpoint;
pub mod rollback;
pub mod state;

pub use agent::{AgentLoop, RunOutcome, RunSpec};
pub use cancel::CancelToken;
pub use checkpoint::Checkpointer;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttemptSpec {
    pub session: SessionId,
    pub attempt: AttemptId,
    pub node: TaskNode,
    pub choice: ModelChoice,
    pub context: ContextPack,
    pub previous_failure: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttemptOutcome {
    pub completed: bool,
    pub summary: String,
    pub spend: Spend,
}

pub trait Harness: Send + Sync {
    fn run(&self, spec: AttemptSpec) -> BoxFuture<'_, Result<AttemptOutcome>>;
}
