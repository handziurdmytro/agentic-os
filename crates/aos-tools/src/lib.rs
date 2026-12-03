#![forbid(unsafe_code)]

use std::path::PathBuf;

use aos_core::BoxFuture;
use aos_sandbox::SandboxId;
use serde::{Deserialize, Serialize};

pub mod bash;
pub mod fs;
pub mod path;
pub mod schema;
pub mod search;
pub mod toolset;
pub mod tracker;

pub use toolset::ToolSet;
pub use tracker::ReadTracker;

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error("io error during {op}: {kind:?}")]
    Io {
        op: &'static str,
        kind: std::io::ErrorKind,
    },
    #[error(transparent)]
    Sandbox(#[from] aos_sandbox::Error),
    #[error("duplicate tool name: {0}")]
    DuplicateTool(String),
    /// A tool name does not match `^[a-zA-Z0-9_-]{1,64}$`.
    #[error("invalid tool name: {0}")]
    InvalidToolName(String),
}

pub type Result<T> = std::result::Result<T, Error>;

/// Blast radius of one tool call. Invariant: `Irreversible` calls are never auto-approved and add
/// +1 to the routing rung of a node that needs them (unchecked).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Risk {
    ReadOnly,
    /// Side effects confined to the sandbox worktree.
    Reversible,
    /// Side effects outside the sandbox (push, publish, network writes).
    Irreversible,
}

/// What the model sees about a tool. Invariant: each built-in tool's `input_schema` is a
/// hand-written JSON Schema object that passes `schema::check_strict_schema` (test: tests/fs.rs::schemas_are_strict, tests/search.rs::schemas_are_strict, tests/bash.rs::risk_follows_confinement).
/// `name` is unique within a tool set (test: src/toolset.rs::tests::duplicate_name_rejected).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub input_schema: serde_json::Value,
    pub risk: Risk,
}

/// Result returned to the model. Invariant: `is_error` results are returned to the model as
/// `tool_result` with `is_error: true`, never raised as AOS errors (unchecked).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolOutput {
    pub content: String,
    pub is_error: bool,
}

/// Per-call context. Contract: holds no secrets and `root` is absolute and canonical (unchecked).
/// Invariant: every path the fs and search tools touch resolves inside `root` (test: tests/fs.rs::paths_outside_root_are_errors, tests/search.rs::path_outside_root_is_error).
/// Hazard: `bash` does not resolve paths; only its sandbox bounds what it touches (unchecked).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolContext {
    pub sandbox: SandboxId,
    pub root: PathBuf,
}

pub trait Tool: Send + Sync {
    fn spec(&self) -> ToolSpec;
    /// Run the tool. A failure caused by the model's input (bad path, stale file, no match) is
    /// `Ok(ToolOutput { is_error: true, .. })`; `Err` is an infrastructure failure. The harness
    /// turns both into `is_error` results and never aborts the run (unchecked).
    fn execute<'a>(
        &'a self,
        ctx: &'a ToolContext,
        input: serde_json::Value,
    ) -> BoxFuture<'a, Result<ToolOutput>>;
}
