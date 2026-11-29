//! # aos-tools
//!
//! Single responsibility: the tools a model may call — fs read/edit with a staleness check, bash
//! in the sandbox, search, git — and the MCP client (rmcp) that exposes remote tools through the
//! same [`Tool`] trait.
//!
//! Invariants: every tool declares a [`Risk`]; a tool set is fixed for a whole node conversation
//! (changing tools invalidates the prompt cache); edits fail if the file changed since it was read.
#![forbid(unsafe_code)]

use aos_core::BoxFuture;
use aos_sandbox::SandboxId;
use serde::{Deserialize, Serialize};

/// Errors of aos-tools.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The operation is not implemented yet (M0 stub).
    #[error("not implemented yet: {0}")]
    Unimplemented(&'static str),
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
    /// Tool name.
    pub name: String,
    /// Description shown to the model.
    pub description: String,
    /// JSON Schema of the input.
    pub input_schema: serde_json::Value,
    /// Risk level.
    pub risk: Risk,
}

/// Result returned to the model. Invariant: `is_error` results are returned to the model as
/// `tool_result` with `is_error: true`, never raised as AOS errors.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolOutput {
    /// Text content.
    pub content: String,
    /// Whether the call failed.
    pub is_error: bool,
}

/// Per-call context. Invariant: holds no secrets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolContext {
    /// Sandbox the call runs in.
    pub sandbox: SandboxId,
}

/// A callable tool.
pub trait Tool: Send + Sync {
    /// Static description of the tool.
    fn spec(&self) -> ToolSpec;
    /// Executes one call.
    fn execute<'a>(
        &'a self,
        ctx: &'a ToolContext,
        input: serde_json::Value,
    ) -> BoxFuture<'a, Result<ToolOutput>>;
}
