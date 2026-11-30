//! # aos-sandbox
//!
//! Single responsibility: disposable execution environments for node attempts — a git worktree
//! per attempt, confined with landlock/bubblewrap and resource limits.
//!
//! Invariants: sandboxes never receive secrets (no API key, no MCP tokens); a sandbox can be
//! destroyed at any time and its death surfaces to the model as a tool error, not a crash.
#![forbid(unsafe_code)]

mod bwrap;
mod local;

pub use local::LocalSandbox;

use aos_core::BoxFuture;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Errors of aos-sandbox.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The requested feature is not supported by this sandbox.
    #[error("unsupported: {0}")]
    Unsupported(&'static str),
    /// No live sandbox has this id.
    #[error("sandbox not found: {0:?}")]
    NotFound(SandboxId),
    /// The request or spec is malformed.
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    /// Spawning the process failed.
    #[error("spawn failed: {kind}")]
    Spawn {
        /// The OS error kind.
        kind: std::io::ErrorKind,
    },
    /// The sandbox backend is not available on this host.
    #[error("sandbox unavailable: {0}")]
    Unavailable(String),
}

/// Result alias for aos-sandbox.
pub type Result<T> = std::result::Result<T, Error>;

/// Filesystem confinement of sandboxed commands.
/// Invariant: `None` means no confinement (callers must treat commands as irreversible);
/// `extra_ro_paths` are absolute host paths mounted read-only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Confinement {
    /// No filesystem confinement.
    None,
    /// Run under bubblewrap.
    Bubblewrap {
        /// Extra read-only host paths.
        extra_ro_paths: Vec<PathBuf>,
    },
}

/// What to create. Invariant: `base_rev`, when `Some`, is a commit that exists in `repo`;
/// `None` means in place: the sandbox root is `repo` itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxSpec {
    pub repo: PathBuf,
    pub base_rev: Option<String>,
    pub confinement: Confinement,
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
    fn create(&self, spec: SandboxSpec) -> BoxFuture<'_, Result<SandboxId>>;
    fn exec<'a>(
        &'a self,
        id: &'a SandboxId,
        request: ExecRequest,
    ) -> BoxFuture<'a, Result<ExecOutput>>;
    /// Destroys a sandbox and its worktree. Idempotent.
    fn destroy<'a>(&'a self, id: &'a SandboxId) -> BoxFuture<'a, Result<()>>;
}
