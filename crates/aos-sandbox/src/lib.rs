#![forbid(unsafe_code)]

mod bwrap;
pub mod checkpoint;
mod local;

pub use checkpoint::{ChangeKind, FileChange, GitCheckpoints, RestoreOutcome};
pub use local::{LocalSandbox, check_env, is_secret_env_name, remove_worktree};

use aos_core::BoxFuture;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("unsupported: {0}")]
    Unsupported(&'static str),
    #[error("sandbox not found: {0:?}")]
    NotFound(SandboxId),
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    #[error("spawn failed: {kind}")]
    Spawn { kind: std::io::ErrorKind },
    #[error("sandbox unavailable: {0}")]
    Unavailable(String),
    #[error("git {op} failed (exit {code:?}): {stderr}")]
    Git {
        op: &'static str,
        code: Option<i32>,
        stderr: String,
    },
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Confinement {
    None,
    Bubblewrap { extra_ro_paths: Vec<PathBuf> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxSpec {
    pub repo: PathBuf,
    pub base_rev: Option<String>,
    pub confinement: Confinement,
    pub network: bool,
    pub max_memory_bytes: Option<u64>,
    #[serde(default)]
    pub worktree: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SandboxId(pub String);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecRequest {
    pub argv: Vec<String>,
    pub cwd: PathBuf,
    pub timeout_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecOutput {
    pub exit_code: Option<i32>,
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
    fn destroy<'a>(&'a self, id: &'a SandboxId) -> BoxFuture<'a, Result<()>>;
}
