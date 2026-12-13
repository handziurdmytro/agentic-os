use std::collections::HashSet;
use std::sync::Arc;

use aos_core::CapabilitySet;
use aos_tools::Tool;
use serde::{Deserialize, Serialize};

use crate::client::McpClient;
use crate::config::McpConfig;
use crate::secret::{CredentialProxy, EnvCredentialProxy};
use crate::tool::{McpTool, ToolInfo};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerStatus {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Default)]
pub struct McpServers {
    servers: Vec<ServerStatus>,
    tools: Vec<Arc<McpTool>>,
    warnings: Vec<String>,
}

impl std::fmt::Debug for McpServers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpServers")
            .field("servers", &self.servers)
            .field(
                "tools",
                &self.tools.iter().map(|t| t.name()).collect::<Vec<_>>(),
            )
            .finish()
    }
}

impl McpServers {
    pub async fn connect(config: &McpConfig) -> McpServers {
        McpServers::connect_with(config, &EnvCredentialProxy::default()).await
    }

    pub async fn connect_with(config: &McpConfig, proxy: &dyn CredentialProxy) -> McpServers {
        let connected = futures_util::future::join_all(config.servers.iter().map(
            |(name, server)| async move {
                let listed = async {
                    let client = Arc::new(McpClient::connect_with(name, server, proxy).await?);
                    let tools = client.list_tools().await?;
                    Ok::<_, crate::Error>((client, tools))
                };
                (name.clone(), server.trust_read_only_hint, listed.await)
            },
        ))
        .await;
        let mut out = McpServers::default();
        let mut names = HashSet::new();
        for (name, trust, listed) in connected {
            match listed {
                Err(e) => {
                    tracing::warn!(server = %name, "MCP server failed: {e}");
                    out.servers.push(ServerStatus {
                        name,
                        error: Some(e.to_string()),
                    });
                }
                Ok((client, raw_tools)) => {
                    for raw in raw_tools {
                        out.add(&client, raw, trust, &mut names);
                    }
                    out.servers.push(ServerStatus { name, error: None });
                }
            }
        }
        out
    }

    fn add(
        &mut self,
        client: &Arc<McpClient>,
        raw: serde_json::Value,
        trust: bool,
        names: &mut HashSet<String>,
    ) {
        let server = client.server();
        let info: ToolInfo = match serde_json::from_value(raw) {
            Ok(info) => info,
            Err(e) => {
                self.warn(format!(
                    "{server}: skipped a tool that does not parse ({:?})",
                    e.classify()
                ));
                return;
            }
        };
        let Some(tool) = McpTool::new(client.clone(), &info, trust) else {
            self.warn(format!(
                "{server}: skipped tool {:?}: the name cannot be mapped to mcp__{server}__<tool> (letters, digits, _ and -, at most 64 chars)",
                info.name
            ));
            return;
        };
        if !names.insert(tool.name().to_owned()) {
            self.warn(format!(
                "{server}: skipped tool {:?}: {} is already taken",
                info.name,
                tool.name()
            ));
            return;
        }
        self.tools.push(Arc::new(tool));
    }

    fn warn(&mut self, text: String) {
        tracing::warn!("{text}");
        self.warnings.push(text);
    }

    pub fn servers(&self) -> &[ServerStatus] {
        &self.servers
    }

    pub fn tools(&self) -> &[Arc<McpTool>] {
        &self.tools
    }

    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    pub fn any_failed(&self) -> bool {
        self.servers.iter().any(|s| s.error.is_some())
    }

    pub fn tools_for(&self, caps: Option<&CapabilitySet>) -> Vec<Arc<dyn Tool>> {
        self.tools
            .iter()
            .filter(|t| caps.is_none_or(|c| c.allows_mcp(t.server(), t.tool())))
            .map(|t| t.clone() as Arc<dyn Tool>)
            .collect()
    }
}
