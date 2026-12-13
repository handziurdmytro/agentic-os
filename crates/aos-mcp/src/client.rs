use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use aos_tools::ToolOutput;
use serde_json::{Value, json};

use crate::config::{Endpoint, ServerConfig};
use crate::transport::{Conn, HttpConn, RpcError, StdioConn};
use crate::{Error, Result};

pub const PROTOCOL_VERSION: &str = "2025-11-25";
pub const MAX_OUTPUT_BYTES: usize = 64 * 1024;
const MAX_PAGES: usize = 100;
const MAX_ERROR_CHARS: usize = 2000;
const NO_EFFECT_KNOWN: &str = "the call may or may not have taken effect";

pub struct McpClient {
    server: String,
    conn: Conn,
    timeout: Duration,
    next_id: AtomicU64,
    protocol: String,
}

impl RpcError {
    fn describe(&self, timeout: Duration) -> String {
        match self {
            RpcError::Closed(reason) => format!("{reason}; {NO_EFFECT_KNOWN}"),
            RpcError::Timeout => {
                format!("timed out after {} s; {NO_EFFECT_KNOWN}", timeout.as_secs())
            }
            RpcError::Rpc { code, message } => {
                format!("error {code}: {}", cut_chars(message, MAX_ERROR_CHARS))
            }
            RpcError::Protocol(reason) | RpcError::Transport(reason) => reason.clone(),
        }
    }
}

fn cut_chars(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((i, _)) => format!("{}...", &text[..i]),
        None => text.to_owned(),
    }
}

impl McpClient {
    pub async fn connect(name: &str, config: &ServerConfig) -> Result<McpClient> {
        let err = |reason: String| Error::Server {
            server: name.to_owned(),
            reason,
        };
        let conn = match config.endpoint(name)? {
            Endpoint::Stdio {
                command,
                args,
                env,
                cwd,
            } => Conn::Stdio(
                StdioConn::spawn(&command, &args, &env, cwd.as_ref())
                    .map_err(|e| err(format!("cannot start {command}: {}", e.kind())))?,
            ),
            Endpoint::Http { url } => Conn::Http(HttpConn::new(url).map_err(err)?),
        };
        let mut client = McpClient {
            server: name.to_owned(),
            conn,
            timeout: Duration::from_secs(config.timeout_secs),
            next_id: AtomicU64::new(1),
            protocol: PROTOCOL_VERSION.to_owned(),
        };
        let init = json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": {"name": "aos", "version": env!("CARGO_PKG_VERSION")},
        });
        let result = client
            .request("initialize", init)
            .await
            .map_err(|e| err(format!("initialize: {}", e.describe(client.timeout))))?;
        if let Some(version) = result.get("protocolVersion").and_then(Value::as_str) {
            client.protocol = version.to_owned();
        }
        if let Conn::Http(http) = &client.conn {
            http.set_protocol(client.protocol.clone());
        }
        let initialized = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
        match tokio::time::timeout(client.timeout, client.conn.notify(initialized)).await {
            Ok(Ok(())) => Ok(client),
            Ok(Err(e)) => Err(err(format!("initialized: {}", e.describe(client.timeout)))),
            Err(_) => Err(err(format!(
                "initialized: {}",
                RpcError::Timeout.describe(client.timeout)
            ))),
        }
    }

    pub fn server(&self) -> &str {
        &self.server
    }

    pub fn protocol(&self) -> &str {
        &self.protocol
    }

    pub async fn list_tools(&self) -> Result<Vec<Value>> {
        let err = |reason: String| Error::Server {
            server: self.server.clone(),
            reason,
        };
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        let mut seen = HashSet::new();
        for _ in 0..MAX_PAGES {
            let params = match &cursor {
                Some(c) => json!({"cursor": c}),
                None => json!({}),
            };
            let result = self
                .request("tools/list", params)
                .await
                .map_err(|e| err(format!("tools/list: {}", e.describe(self.timeout))))?;
            if let Some(list) = result.get("tools").and_then(Value::as_array) {
                tools.extend(list.iter().cloned());
            }
            match result
                .get("nextCursor")
                .and_then(Value::as_str)
                .filter(|c| !c.is_empty())
            {
                Some(c) if seen.insert(c.to_owned()) => cursor = Some(c.to_owned()),
                Some(_) => return Err(err("tools/list repeated a cursor".to_owned())),
                None => return Ok(tools),
            }
        }
        Err(err(format!(
            "tools/list returned more than {MAX_PAGES} pages"
        )))
    }

    pub async fn call_tool(&self, tool: &str, arguments: Value) -> ToolOutput {
        let params = json!({"name": tool, "arguments": arguments});
        match self.request("tools/call", params).await {
            Ok(result) => render_result(&result),
            Err(e) => ToolOutput {
                content: format!(
                    "MCP tool {}/{tool}: {}",
                    self.server,
                    e.describe(self.timeout)
                ),
                is_error: true,
                shell: None,
            },
        }
    }

    async fn request(&self, method: &str, params: Value) -> std::result::Result<Value, RpcError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let msg = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        match tokio::time::timeout(self.timeout, self.conn.round_trip(id, msg)).await {
            Err(_) => {
                self.conn.forget(id);
                let cancel = json!({
                    "jsonrpc": "2.0",
                    "method": "notifications/cancelled",
                    "params": {"requestId": id, "reason": "timeout"},
                });
                let _ =
                    tokio::time::timeout(Duration::from_secs(1), self.conn.notify(cancel)).await;
                Err(RpcError::Timeout)
            }
            Ok(Err(e)) => Err(e),
            Ok(Ok(resp)) => match resp.get("error") {
                Some(error) => Err(RpcError::Rpc {
                    code: error.get("code").and_then(Value::as_i64).unwrap_or(0),
                    message: error
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                }),
                None => Ok(resp.get("result").cloned().unwrap_or(Value::Null)),
            },
        }
    }
}

pub fn render_result(result: &Value) -> ToolOutput {
    let mut parts: Vec<String> = Vec::new();
    for item in result
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let kind = item.get("type").and_then(Value::as_str);
        match (kind, item.get("text").and_then(Value::as_str)) {
            (Some("text"), Some(text)) => parts.push(text.to_owned()),
            (Some(kind), _) => parts.push(format!("[{} content omitted]", cut_chars(kind, 40))),
            (None, _) => parts.push("[unknown content omitted]".to_owned()),
        }
    }
    if parts.is_empty()
        && let Some(structured) = result.get("structuredContent")
    {
        parts.push(structured.to_string());
    }
    let mut content = parts.join("\n");
    if content.is_empty() {
        content = "(empty result)".to_owned();
    }
    ToolOutput {
        content: cap(content),
        is_error: result.get("isError").and_then(Value::as_bool) == Some(true),
        shell: None,
    }
}

fn cap(text: String) -> String {
    if text.len() <= MAX_OUTPUT_BYTES {
        return text;
    }
    let mut end = MAX_OUTPUT_BYTES;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!(
        "{}\n[output truncated: {end} of {} bytes shown]",
        &text[..end],
        text.len()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_joined_and_other_content_is_summarized() {
        let out = render_result(&json!({
            "content": [
                {"type": "text", "text": "a"},
                {"type": "image", "data": "AAAA", "mimeType": "image/png"},
                {"type": "hologram", "x": 1},
                {"no_type": true},
                {"type": "text", "text": "b", "annotations": {"audience": ["user"]}}
            ],
            "isError": false,
            "extra": {"ignored": true}
        }));
        assert_eq!(
            out.content,
            "a\n[image content omitted]\n[hologram content omitted]\n[unknown content omitted]\nb"
        );
        assert!(!out.is_error);
    }

    #[test]
    fn is_error_and_structured_content_and_empty_results() {
        let out =
            render_result(&json!({"content": [{"type":"text","text":"bad"}], "isError": true}));
        assert!(out.is_error && out.content == "bad");
        let out = render_result(&json!({"content": [], "structuredContent": {"n": 1}}));
        assert_eq!(out.content, r#"{"n":1}"#);
        assert_eq!(render_result(&json!({})).content, "(empty result)");
        assert!(!render_result(&json!({"isError": "yes"})).is_error);
    }

    #[test]
    fn output_is_capped_on_a_char_boundary() {
        let long = "é".repeat(MAX_OUTPUT_BYTES);
        let out = render_result(&json!({"content": [{"type": "text", "text": long}]}));
        assert!(out.content.len() < MAX_OUTPUT_BYTES + 100);
        assert!(
            out.content.ends_with(&format!(
                "[output truncated: {MAX_OUTPUT_BYTES} of {} bytes shown]",
                MAX_OUTPUT_BYTES * 2
            )),
            "{}",
            &out.content[out.content.len() - 80..]
        );
    }
}
