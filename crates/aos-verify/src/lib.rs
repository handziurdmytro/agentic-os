#![forbid(unsafe_code)]

use aos_core::{BoxFuture, TaskNode};
use aos_sandbox::SandboxId;
use serde::{Deserialize, Serialize};

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("not implemented yet: {0}")]
    Unimplemented(&'static str),
}

pub type Result<T> = std::result::Result<T, Error>;

/// Invariant: `passed` iff the command exited 0 within its timeout (unchecked).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckResult {
    pub command: String,
    pub passed: bool,
    pub output_tail: String,
}

/// Invariant: `passed` implies every check passed; `reason` is non-empty when `passed` is false
/// (unchecked).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Verdict {
    pub passed: bool,
    /// Command results, in order.
    pub checks: Vec<CheckResult>,
    pub judge: Option<String>,
    /// Failure reason for the next attempt.
    pub reason: String,
}

/// A failing command is a failure regardless of the judge; the judge never sees the executor's
/// transcript (unchecked).
pub trait Verifier: Send + Sync {
    fn verify<'a>(
        &'a self,
        node: &'a TaskNode,
        sandbox: &'a SandboxId,
    ) -> BoxFuture<'a, Result<Verdict>>;
}
