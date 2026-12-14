#![forbid(unsafe_code)]

use std::path::PathBuf;

pub mod client;
pub mod config;
pub mod gateway;
pub mod remote;
pub mod secret;
pub mod servers;
mod sse;
pub mod token;
pub mod tool;
mod transport;

pub use client::{McpClient, PROTOCOL_VERSION, render_result};
pub use config::{AuthConfig, McpConfig, ServerConfig};
pub use gateway::{Gateway, RemoteToolSpec};
pub use remote::{GatewayClient, RemoteMcpTool, check_gateway_url};
pub use secret::{CredentialProxy, EnvCredentialProxy, MIN_SECRET_BYTES, SecretValue, Secrets};
pub use servers::{McpServers, ServerStatus};
pub use token::{GATEWAY_KEY_ENV, GatewayKey, SessionClaims};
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
    #[error("gateway key: {0}")]
    GatewayKey(String),
    #[error("session token: {0}")]
    Token(String),
    #[error("MCP gateway: {0}")]
    Gateway(String),
}

pub type Result<T> = std::result::Result<T, Error>;
