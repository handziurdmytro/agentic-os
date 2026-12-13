#![forbid(unsafe_code)]

use std::path::PathBuf;

use aos_core::{BoxFuture, ShellRecord};
use aos_sandbox::SandboxId;
use serde::{Deserialize, Serialize};

pub const SANDBOXED_REASON: &str = "sandboxed";

pub mod bash;
pub mod fs;
pub mod path;
pub mod schema;
pub mod search;
pub mod shell_policy;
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
    #[error("invalid tool name: {0}")]
    InvalidToolName(String),
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Risk {
    ReadOnly,
    Reversible,
    Irreversible,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub input_schema: serde_json::Value,
    pub risk: Risk,
    #[serde(default = "strict_by_default")]
    pub strict: bool,
}

fn strict_by_default() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolOutput {
    pub content: String,
    pub is_error: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<ShellRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "paths", rename_all = "snake_case")]
pub enum WriteTargets {
    Exact(Vec<String>),
    Inferred(Vec<String>),
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolContext {
    pub sandbox: SandboxId,
    pub root: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caps: Option<aos_core::CapabilitySet>,
}

pub(crate) fn root_relative(root: &std::path::Path, path: &std::path::Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    let parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    (!parts.is_empty()).then(|| parts.join("/"))
}

pub trait Tool: Send + Sync {
    fn spec(&self) -> ToolSpec;
    fn risk_for(&self, _input: &serde_json::Value, _ctx: &ToolContext) -> (Risk, String) {
        (self.spec().risk, String::new())
    }
    fn write_targets(&self, _input: &serde_json::Value, _ctx: &ToolContext) -> WriteTargets {
        if self.spec().risk == Risk::ReadOnly {
            WriteTargets::Exact(Vec::new())
        } else {
            WriteTargets::Unknown
        }
    }
    fn capability(&self) -> Option<aos_core::Capability> {
        None
    }
    fn execute<'a>(
        &'a self,
        ctx: &'a ToolContext,
        input: serde_json::Value,
    ) -> BoxFuture<'a, Result<ToolOutput>>;
}
