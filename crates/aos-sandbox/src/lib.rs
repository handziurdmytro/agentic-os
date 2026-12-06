#![forbid(unsafe_code)]

mod bwrap;
pub mod checkpoint;
mod local;

pub use checkpoint::{ChangeKind, FileChange, GitCheckpoints, RestoreOutcome};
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
    /// `code` is `None` when a signal ended git; `stderr` is lossy UTF-8 capped at 4 KiB (unchecked).
    #[error("git {op} failed (exit {code:?}): {stderr}")]
    Git {
        op: &'static str,
        code: Option<i32>,
        stderr: String,
    },
}

/// Result alias for aos-sandbox.
pub type Result<T> = std::result::Result<T, Error>;

/// `None` means no confinement: callers must treat commands as irreversible (unchecked).
/// `extra_ro_paths` are absolute host paths mounted read-only (test: tests/bwrap.rs::bwrap_rejects_binding_slash_or_home).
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

/// `base_rev: Some(_)` is `Error::Unsupported` for now (test: tests/local.rs::worktree_spec_unsupported).
/// `None` means in place: the sandbox root is `repo` itself (test: tests/local.rs::exec_runs_in_root).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxSpec {
    pub repo: PathBuf,
    pub base_rev: Option<String>,
    pub confinement: Confinement,
    pub network: bool,
    /// Bytes; not enforced by any implementation yet (unchecked).
    pub max_memory_bytes: Option<u64>,
}

/// Valid until passed to [`Sandbox::destroy`]; later `exec` is `Error::NotFound` (test: tests/local.rs::destroy_is_idempotent_and_keeps_dir).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SandboxId(pub String);

/// `argv` must be non-empty (unchecked). `cwd` is relative to the sandbox root and must stay inside it (test: tests/local.rs::cwd_outside_root_rejected).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecRequest {
    /// Program and arguments; no shell is involved unless `argv[0]` is one.
    pub argv: Vec<String>,
    pub cwd: PathBuf,
    /// Seconds, wall clock.
    pub timeout_secs: u64,
}

/// `exit_code` is `None` on timeout (test: tests/bwrap.rs::bwrap_timeout_kills_inner_processes) and when a signal killed the process (unchecked).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecOutput {
    pub exit_code: Option<i32>,
    /// Each of `stdout` and `stderr` is capped at 64 KiB with a `[truncated N bytes]` marker (test: tests/local.rs::exec_output_is_capped).
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
}

pub trait Sandbox: Send + Sync {
    fn create(&self, spec: SandboxSpec) -> BoxFuture<'_, Result<SandboxId>>;
    fn exec<'a>(
        &'a self,
        id: &'a SandboxId,
        request: ExecRequest,
    ) -> BoxFuture<'a, Result<ExecOutput>>;
    /// Idempotent; never deletes files of an in-place sandbox (test: tests/local.rs::destroy_is_idempotent_and_keeps_dir).
    fn destroy<'a>(&'a self, id: &'a SandboxId) -> BoxFuture<'a, Result<()>>;
}
