use std::sync::Arc;

use aos_core::{BoxFuture, Capability};
use aos_tools::{Risk, Tool, ToolContext, ToolOutput, ToolSpec};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::client::McpClient;

pub const MAX_DESCRIPTION_CHARS: usize = 4096;
const MAX_NAME_LEN: usize = 64;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolInfo {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default = "empty_object")]
    pub input_schema: Value,
    #[serde(default)]
    pub annotations: Option<ToolAnnotations>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolAnnotations {
    #[serde(default)]
    pub read_only_hint: Option<bool>,
}

fn empty_object() -> Value {
    json!({"type": "object"})
}

pub fn tool_name(server: &str, tool: &str) -> Option<String> {
    let valid = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    };
    let name = format!("mcp__{server}__{tool}");
    (valid(server) && valid(tool) && name.len() <= MAX_NAME_LEN).then_some(name)
}

pub fn risk_of(info: &ToolInfo, trust_read_only_hint: bool) -> Risk {
    let hinted = info
        .annotations
        .as_ref()
        .and_then(|a| a.read_only_hint)
        .unwrap_or(false);
    if trust_read_only_hint && hinted {
        Risk::ReadOnly
    } else {
        Risk::Irreversible
    }
}

pub struct McpTool {
    name: String,
    server: String,
    tool: String,
    description: String,
    schema: Value,
    risk: Risk,
    client: Arc<McpClient>,
}

impl McpTool {
    pub fn new(
        client: Arc<McpClient>,
        info: &ToolInfo,
        trust_read_only_hint: bool,
    ) -> Option<McpTool> {
        let server = client.server().to_owned();
        let name = tool_name(&server, &info.name)?;
        let description = info.description.clone().unwrap_or_default();
        let description = match description.char_indices().nth(MAX_DESCRIPTION_CHARS) {
            Some((i, _)) => format!("{}...", &description[..i]),
            None => description,
        };
        let schema = match &info.input_schema {
            Value::Object(_) => info.input_schema.clone(),
            _ => empty_object(),
        };
        Some(McpTool {
            name,
            server,
            tool: info.name.clone(),
            description,
            schema,
            risk: risk_of(info, trust_read_only_hint),
            client,
        })
    }

    pub fn server(&self) -> &str {
        &self.server
    }

    pub fn tool(&self) -> &str {
        &self.tool
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn risk(&self) -> Risk {
        self.risk
    }

    pub async fn call(&self, input: Value) -> ToolOutput {
        if !input.is_object() {
            return ToolOutput {
                content: "input must be a JSON object".to_owned(),
                is_error: true,
                shell: None,
            };
        }
        self.client.call_tool(&self.tool, input).await
    }
}

impl Tool for McpTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.name.clone(),
            description: self.description.clone(),
            input_schema: self.schema.clone(),
            risk: self.risk,
            strict: false,
        }
    }

    fn capability(&self) -> Option<Capability> {
        Some(Capability::Mcp {
            server: self.server.clone(),
            tool: self.tool.clone(),
        })
    }

    fn execute<'a>(
        &'a self,
        ctx: &'a ToolContext,
        input: Value,
    ) -> BoxFuture<'a, aos_tools::Result<ToolOutput>> {
        Box::pin(async move {
            if let Some(caps) = &ctx.caps
                && !caps.allows_mcp(&self.server, &self.tool)
            {
                return Ok(ToolOutput {
                    content: format!(
                        "MCP tool {}/{} is not granted to this task node; nothing was sent",
                        self.server, self.tool
                    ),
                    is_error: true,
                    shell: None,
                });
            }
            Ok(self.call(input).await)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(raw: Value) -> ToolInfo {
        serde_json::from_value(raw).unwrap()
    }

    #[test]
    fn names_map_only_when_valid_and_short_enough() {
        assert_eq!(
            tool_name("fs", "read-file_2").as_deref(),
            Some("mcp__fs__read-file_2")
        );
        assert_eq!(tool_name("fs", "read.file"), None);
        assert_eq!(tool_name("fs", "a b"), None);
        assert_eq!(tool_name("fs", ""), None);
        let longest = "t".repeat(64 - "mcp__fs__".len());
        assert!(tool_name("fs", &longest).is_some());
        assert_eq!(tool_name("fs", &format!("{longest}x")), None);
    }

    #[test]
    fn read_only_only_with_trust_and_a_true_hint() {
        let ro = info(json!({"name": "r", "annotations": {"readOnlyHint": true, "title": "x"}}));
        let rw = info(json!({"name": "w", "annotations": {"readOnlyHint": false}}));
        let none = info(json!({"name": "n", "inputSchema": {"type": "object"}, "extra": 1}));
        assert_eq!(risk_of(&ro, true), Risk::ReadOnly);
        assert_eq!(risk_of(&ro, false), Risk::Irreversible);
        assert_eq!(risk_of(&rw, true), Risk::Irreversible);
        assert_eq!(risk_of(&none, true), Risk::Irreversible);
        assert_eq!(none.input_schema, json!({"type": "object"}));
    }
}
