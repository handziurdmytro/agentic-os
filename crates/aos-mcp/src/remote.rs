use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use aos_core::{BoxFuture, Capability};
use aos_tools::{Risk, Tool, ToolContext, ToolOutput, ToolSpec};
use reqwest::header::{AUTHORIZATION, HeaderValue};
use serde_json::{Value, json};

use crate::gateway::{
    CALL_PATH, CallRequest, CallResponse, GatewayError, RemoteToolSpec, TOOLS_PATH, ToolsResponse,
};
use crate::tool::{MAX_DESCRIPTION_CHARS, tool_name};
use crate::{Error, Result};

pub const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_secs(3630);

const MAX_ERROR_CHARS: usize = 2000;

pub struct GatewayClient {
    http: reqwest::Client,
    base: String,
    auth: HeaderValue,
    calls: AtomicU64,
}

impl std::fmt::Debug for GatewayClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GatewayClient")
            .field("base", &self.base)
            .finish_non_exhaustive()
    }
}

pub fn check_gateway_url(url: &str) -> Result<String> {
    let url = url.trim().trim_end_matches('/');
    let rest = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"));
    match rest {
        Some(host) if !host.is_empty() && !host.contains('@') => Ok(url.to_owned()),
        _ => Err(Error::Gateway(
            "the gateway URL must be http(s)://host[:port] without credentials".to_owned(),
        )),
    }
}

fn cut(text: &str) -> String {
    match text.char_indices().nth(MAX_ERROR_CHARS) {
        Some((i, _)) => format!("{}...", &text[..i]),
        None => text.to_owned(),
    }
}

fn reason_of(body: &str) -> String {
    serde_json::from_str::<GatewayError>(body)
        .map(|e| e.error)
        .unwrap_or_else(|_| body.trim().to_owned())
}

impl GatewayClient {
    pub fn new(base: &str, token: &str) -> Result<GatewayClient> {
        GatewayClient::with_timeout(base, token, DEFAULT_CALL_TIMEOUT)
    }

    pub fn with_timeout(base: &str, token: &str, timeout: Duration) -> Result<GatewayClient> {
        let base = check_gateway_url(base)?;
        let mut auth = HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| Error::Gateway("the session token is not a valid header".to_owned()))?;
        auth.set_sensitive(true);
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(timeout)
            .build()
            .map_err(|e| Error::Gateway(format!("cannot build the HTTP client: {e}")))?;
        Ok(GatewayClient {
            http,
            base,
            auth,
            calls: AtomicU64::new(0),
        })
    }

    pub async fn list(&self) -> Result<Vec<RemoteToolSpec>> {
        let failed = |why: String| Error::Gateway(format!("cannot list the gateway tools: {why}"));
        let resp = self
            .http
            .get(format!("{}{TOOLS_PATH}", self.base))
            .header(AUTHORIZATION, self.auth.clone())
            .send()
            .await
            .map_err(|e| failed(e.without_url().to_string()))?;
        let status = resp.status();
        let body = resp
            .text()
            .await
            .map_err(|e| failed(e.without_url().to_string()))?;
        if !status.is_success() {
            return Err(failed(format!(
                "HTTP {}: {}",
                status.as_u16(),
                cut(&reason_of(&body))
            )));
        }
        serde_json::from_str::<ToolsResponse>(&body)
            .map(|r| r.tools)
            .map_err(|e| failed(format!("bad response ({:?})", e.classify())))
    }

    pub async fn tools(self: Arc<Self>) -> Result<Vec<Arc<dyn Tool>>> {
        let specs = self.list().await?;
        let mut out: Vec<Arc<dyn Tool>> = Vec::new();
        let mut names = std::collections::HashSet::new();
        for spec in specs {
            match RemoteMcpTool::new(self.clone(), spec) {
                Some(t) if names.insert(t.name.clone()) => out.push(Arc::new(t)),
                Some(t) => tracing::warn!("gateway tool {} listed twice; kept the first", t.name),
                None => tracing::warn!("skipped a gateway tool whose name cannot be mapped"),
            }
        }
        Ok(out)
    }

    pub async fn call(&self, server: &str, tool: &str, input: Value) -> ToolOutput {
        let n = self.calls.fetch_add(1, Ordering::Relaxed) + 1;
        let call_id = format!("{}-{n}", std::process::id());
        let req = CallRequest {
            server: server.to_owned(),
            tool: tool.to_owned(),
            input,
            call_id,
        };
        let error = |content: String| ToolOutput {
            content: format!("MCP tool {server}/{tool} via the gateway: {content}"),
            is_error: true,
            shell: None,
        };
        let unknown = "the call may or may not have taken effect";
        let resp = match self
            .http
            .post(format!("{}{CALL_PATH}", self.base))
            .header(AUTHORIZATION, self.auth.clone())
            .json(&req)
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) if e.is_connect() => {
                return error(format!(
                    "cannot reach the gateway ({}); nothing was sent",
                    e.without_url()
                ));
            }
            Err(e) => return error(format!("{}; {unknown}", e.without_url())),
        };
        let status = resp.status();
        let body = match resp.text().await {
            Ok(b) => b,
            Err(e) => return error(format!("{}; {unknown}", e.without_url())),
        };
        match status.as_u16() {
            200..=299 => match serde_json::from_str::<CallResponse>(&body) {
                Ok(r) => ToolOutput {
                    content: r.content,
                    is_error: r.is_error,
                    shell: None,
                },
                Err(_) => error(format!("the gateway sent an unreadable result; {unknown}")),
            },
            401 => error(format!(
                "the gateway refused the session token: {}",
                cut(&reason_of(&body))
            )),
            403 => error(format!("not granted: {}", cut(&reason_of(&body)))),
            s if s >= 500 => error(format!("HTTP {s}: {}; {unknown}", cut(&reason_of(&body)))),
            s => error(format!("HTTP {s}: {}", cut(&reason_of(&body)))),
        }
    }
}

pub fn risk_from(name: &str) -> Risk {
    match name {
        "read_only" => Risk::ReadOnly,
        "reversible" => Risk::Reversible,
        _ => Risk::Irreversible,
    }
}

pub struct RemoteMcpTool {
    name: String,
    spec: RemoteToolSpec,
    risk: Risk,
    client: Arc<GatewayClient>,
}

impl RemoteMcpTool {
    pub fn new(client: Arc<GatewayClient>, mut spec: RemoteToolSpec) -> Option<RemoteMcpTool> {
        let name = tool_name(&spec.server, &spec.tool)?;
        if let Some((i, _)) = spec.description.char_indices().nth(MAX_DESCRIPTION_CHARS) {
            spec.description = format!("{}...", &spec.description[..i]);
        }
        if !spec.input_schema.is_object() {
            spec.input_schema = json!({"type": "object"});
        }
        Some(RemoteMcpTool {
            name,
            risk: risk_from(&spec.risk),
            spec,
            client,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn server(&self) -> &str {
        &self.spec.server
    }

    pub fn tool(&self) -> &str {
        &self.spec.tool
    }
}

impl Tool for RemoteMcpTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.name.clone(),
            description: self.spec.description.clone(),
            input_schema: self.spec.input_schema.clone(),
            risk: self.risk,
            strict: false,
        }
    }

    fn capability(&self) -> Option<Capability> {
        Some(Capability::Mcp {
            server: self.spec.server.clone(),
            tool: self.spec.tool.clone(),
        })
    }

    fn execute<'a>(
        &'a self,
        ctx: &'a ToolContext,
        input: Value,
    ) -> BoxFuture<'a, aos_tools::Result<ToolOutput>> {
        Box::pin(async move {
            let (server, tool) = (&self.spec.server, &self.spec.tool);
            if let Some(caps) = &ctx.caps
                && !caps.allows_mcp(server, tool)
            {
                return Ok(ToolOutput {
                    content: format!(
                        "MCP tool {server}/{tool} is not granted to this task node; nothing was sent"
                    ),
                    is_error: true,
                    shell: None,
                });
            }
            if !input.is_object() {
                return Ok(ToolOutput {
                    content: "input must be a JSON object".to_owned(),
                    is_error: true,
                    shell: None,
                });
            }
            Ok(self.client.call(server, tool, input).await)
        })
    }
}
