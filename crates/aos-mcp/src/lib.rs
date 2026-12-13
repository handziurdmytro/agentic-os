#![forbid(unsafe_code)]

use std::path::PathBuf;

pub mod client;
pub mod config;
pub mod secret;
pub mod servers;
mod sse;
pub mod tool;
mod transport;

pub use client::{McpClient, PROTOCOL_VERSION, render_result};
pub use config::{AuthConfig, McpConfig, ServerConfig};
pub use secret::{CredentialProxy, EnvCredentialProxy, MIN_SECRET_BYTES, SecretValue, Secrets};
pub use servers::{McpServers, ServerStatus};
pub use tool::{McpTool, ToolInfo, risk_of, tool_name};

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("cannot read MCP config {path}: {kind}")]
    ReadConfig {
        path: PathBuf,
        kind: std::io::ErrorKind,
    },
    #[error("invalid MCP config: {0}")]
    Config(String),
    #[error("MCP server {server}: {reason}")]
    Server { server: String, reason: String },
    #[error("MCP server {server}: secret {var} {reason}")]
    Secret {
        server: String,
        var: String,
        reason: String,
    },
}

pub type Result<T> = std::result::Result<T, Error>;
