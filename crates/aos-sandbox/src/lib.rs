//! # aos-sandbox
//!
//! Single responsibility: disposable execution environments for node attempts — a git worktree
//! per attempt, confined with landlock/bubblewrap and resource limits.
//!
//! Invariants: sandboxes never receive secrets (no API key, no MCP tokens); a sandbox can be
//! destroyed at any time and its death surfaces to the model as a tool error, not a crash.
#![forbid(unsafe_code)]

use aos_core::BoxFuture;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Errors of aos-sandbox.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The operation is not implemented yet (M0 stub).
    #[error("not implemented yet: {0}")]
    Unimplemented(&'static str),
}

/// Result alias for aos-sandbox.
pub type Result<T> = std::result::Result<T, Error>;

/// What to create. Invariant: `base_rev` is a commit that exists in `repo`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxSpec {
    /// Repository to create a worktree from.
    pub repo: PathBuf,
    /// Commit to check out.
    pub base_rev: String,
    /// Whether outbound network is allowed.
    pub network: bool,
    /// Memory ceiling in bytes.
    pub max_memory_bytes: Option<u64>,
}

/// Handle to a live sandbox. Invariant: valid until passed to [`Sandbox::destroy`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SandboxId(pub String);

/// A command to run. Invariant: `argv` is non-empty; `cwd` is relative to the worktree root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecRequest {
    /// Program and arguments (no shell unless argv[0] is a shell).
    pub argv: Vec<String>,
    /// Working directory relative to the worktree.
    pub cwd: PathBuf,
    /// Wall-clock timeout in seconds.
    pub timeout_secs: u64,
}

/// Result of a command. Invariant: `exit_code` is `None` iff the process was killed or timed out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecOutput {
    /// Exit code.
    pub exit_code: Option<i32>,
    /// Captured stdout (possibly truncated).
    pub stdout: String,
    /// Captured stderr (possibly truncated).
    pub stderr: String,
    /// Whether the timeout fired.
    pub timed_out: bool,
}

/// Creates, uses and destroys sandboxes.
pub trait Sandbox: Send + Sync {
    /// Creates a sandbox.
    fn create(&self, spec: SandboxSpec) -> BoxFuture<'_, Result<SandboxId>>;
    /// Runs a command inside a sandbox.
    fn exec<'a>(
        &'a self,
        id: &'a SandboxId,
        request: ExecRequest,
    ) -> BoxFuture<'a, Result<ExecOutput>>;
    /// Destroys a sandbox and its worktree. Idempotent.
    fn destroy<'a>(&'a self, id: &'a SandboxId) -> BoxFuture<'a, Result<()>>;
}
