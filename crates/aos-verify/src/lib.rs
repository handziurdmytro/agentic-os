//! # aos-verify
//!
//! Single responsibility: decide whether a node attempt passed — the node's verify commands first
//! (in the sandbox), then, only if they pass and acceptance needs judgement, an LLM judge (Opus
//! when the node's risk is high).
//!
//! Invariants: a failing command is a failure regardless of the judge; a verdict always carries a
//! reason that the next attempt can use; the judge never sees the executor's transcript.
#![forbid(unsafe_code)]

use aos_core::{BoxFuture, TaskNode};
use aos_sandbox::SandboxId;
use serde::{Deserialize, Serialize};

/// Errors of aos-verify.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The operation is not implemented yet (M0 stub).
    #[error("not implemented yet: {0}")]
    Unimplemented(&'static str),
}

/// Result alias for aos-verify.
pub type Result<T> = std::result::Result<T, Error>;

/// Outcome of one verify command. Invariant: `passed` iff the command exited 0 within its timeout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckResult {
    /// The command.
    pub command: String,
    /// Whether it passed.
    pub passed: bool,
    /// Output tail kept for the failure reason.
    pub output_tail: String,
}

/// Overall verdict. Invariant: `passed` implies every check passed; `reason` is non-empty when
/// `passed` is false.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Verdict {
    /// Whether the attempt passed.
    pub passed: bool,
    /// Command results, in order.
    pub checks: Vec<CheckResult>,
    /// Judge verdict text, if a judge ran.
    pub judge: Option<String>,
    /// Failure reason for the next attempt.
    pub reason: String,
}

/// Verifies node attempts.
pub trait Verifier: Send + Sync {
    /// Verifies the state of `sandbox` against `node`.
    fn verify<'a>(
        &'a self,
        node: &'a TaskNode,
        sandbox: &'a SandboxId,
    ) -> BoxFuture<'a, Result<Verdict>>;
}
