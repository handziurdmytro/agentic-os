//! # aos-tools
//!
//! Single responsibility: the tools a model may call — fs read/edit with a staleness check, bash
//! in the sandbox, search, git — and the MCP client (rmcp) that exposes remote tools through the
//! same [`Tool`] trait.
//!
//! Invariants: every tool declares a [`Risk`]; a tool set is fixed for a whole node conversation
//! (changing tools invalidates the prompt cache); edits fail if the file changed since it was read.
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

/// Errors of aos-tools.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The tool input was malformed.
    #[error("invalid input: {0}")]
    InvalidInput(String),
    /// An I/O operation failed.
    #[error("io error during {op}: {kind:?}")]
    Io {
        /// The operation that failed.
        op: &'static str,
        /// The I/O error kind.
        kind: std::io::ErrorKind,
    },
    /// The sandbox failed.
    #[error(transparent)]
    Sandbox(#[from] aos_sandbox::Error),
    /// Two tools in a set share a name.
    #[error("duplicate tool name: {0}")]
    DuplicateTool(String),
    /// A tool name does not match `^[a-zA-Z0-9_-]{1,64}$`.
    #[error("invalid tool name: {0}")]
    InvalidToolName(String),
}

/// Result alias for aos-tools.
pub type Result<T> = std::result::Result<T, Error>;

/// Blast radius of one tool call. Invariant: `Irreversible` calls are never auto-approved and add
/// +1 to the routing rung of a node that needs them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Risk {
    /// No side effects.
    ReadOnly,
    /// Side effects confined to the sandbox worktree.
    Reversible,
    /// Side effects outside the sandbox (push, publish, network writes).
    Irreversible,
}

/// What the model sees about a tool. Invariant: `input_schema` is a JSON Schema object (generated
/// with schemars from a Rust type); `name` is unique within a tool set.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    /// Description shown to the model.
    pub description: String,
    pub input_schema: serde_json::Value,
    pub risk: Risk,
}

/// Result returned to the model. Invariant: `is_error` results are returned to the model as
/// `tool_result` with `is_error: true`, never raised as AOS errors.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolOutput {
    pub content: String,
    pub is_error: bool,
}

/// Per-call context. Invariant: holds no secrets; `root` is absolute and canonical, and every
/// path a tool touches resolves inside it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolContext {
    /// The sandbox this call runs in.
    pub sandbox: SandboxId,
    /// Absolute, canonical worktree root; the confinement boundary for file tools.
    pub root: PathBuf,
}

/// A callable tool.
pub trait Tool: Send + Sync {
    /// The spec shown to the model.
    fn spec(&self) -> ToolSpec;
    /// Run the tool. A failure caused by the model's input (bad path, stale file, no match) is
    /// `Ok(ToolOutput { is_error: true, .. })`; `Err` is an infrastructure failure. The harness
    /// turns both into `is_error` results and never aborts the run.
    fn execute<'a>(
        &'a self,
        ctx: &'a ToolContext,
        input: serde_json::Value,
    ) -> BoxFuture<'a, Result<ToolOutput>>;
}
