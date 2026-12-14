use std::future::Future;
use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::servers::McpServers;
use crate::token::{GatewayKey, SessionClaims, now_unix};

pub const MAX_BODY_BYTES: usize = 1024 * 1024;

pub const TOOLS_PATH: &str = "/v1/tools";

pub const CALL_PATH: &str = "/v1/call";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemoteToolSpec {
    pub server: String,
    pub tool: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "object_schema")]
    pub input_schema: Value,
    #[serde(default)]
    pub risk: String,
}

fn object_schema() -> Value {
    serde_json::json!({"type": "object"})
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolsResponse {
    #[serde(default)]
    pub tools: Vec<RemoteToolSpec>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CallRequest {
    pub server: String,
    pub tool: String,
    #[serde(default)]
    pub input: Value,
    #[serde(default)]
    pub call_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallResponse {
    pub content: String,
    #[serde(default)]
    pub is_error: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayError {
    pub error: String,
}

pub struct Gateway {
    key: GatewayKey,
    servers: Arc<McpServers>,
}

impl std::fmt::Debug for Gateway {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Gateway")
            .field("servers", &self.servers)
            .finish_non_exhaustive()
    }
}

fn refuse(status: StatusCode, error: &str) -> Response {
    (
        status,
        axum::Json(GatewayError {
            error: error.to_owned(),
        }),
    )
        .into_response()
}

fn risk_name(risk: aos_tools::Risk) -> &'static str {
    match risk {
        aos_tools::Risk::ReadOnly => "read_only",
        aos_tools::Risk::Reversible => "reversible",
        aos_tools::Risk::Irreversible => "irreversible",
    }
}

impl Gateway {
    pub fn new(key: GatewayKey, servers: Arc<McpServers>) -> Gateway {
        Gateway { key, servers }
    }

    pub fn servers(&self) -> &McpServers {
        &self.servers
    }

    pub fn router(self) -> Router {
        Router::new()
            .route(TOOLS_PATH, get(list))
            .route(CALL_PATH, post(call))
            .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
            .with_state(Arc::new(self))
    }

    fn authorize(&self, headers: &HeaderMap) -> Option<SessionClaims> {
        let token = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .map(str::trim)?;
        self.key
            .verify(token, now_unix())
            .map_err(|e| tracing::info!("gateway refused a session token: {e}"))
            .ok()
    }
}

fn unauthorized() -> Response {
    refuse(
        StatusCode::UNAUTHORIZED,
        "missing, invalid or expired session token",
    )
}

async fn list(State(gw): State<Arc<Gateway>>, headers: HeaderMap) -> Response {
    let Some(claims) = gw.authorize(&headers) else {
        return unauthorized();
    };
    let tools = gw
        .servers
        .tools()
        .iter()
        .filter(|t| claims.allows_mcp(t.server(), t.tool()))
        .map(|t| {
            let spec = aos_tools::Tool::spec(t.as_ref());
            RemoteToolSpec {
                server: t.server().to_owned(),
                tool: t.tool().to_owned(),
                description: spec.description,
                input_schema: spec.input_schema,
                risk: risk_name(spec.risk).to_owned(),
            }
        })
        .collect();
    axum::Json(ToolsResponse { tools }).into_response()
}

async fn call(State(gw): State<Arc<Gateway>>, headers: HeaderMap, body: Bytes) -> Response {
    let Some(claims) = gw.authorize(&headers) else {
        return unauthorized();
    };
    let Ok(req) = serde_json::from_slice::<CallRequest>(&body) else {
        return refuse(
            StatusCode::BAD_REQUEST,
            "the body must be JSON {server, tool, input, call_id}",
        );
    };
    if !claims.allows_mcp(&req.server, &req.tool) {
        return refuse(
            StatusCode::FORBIDDEN,
            &format!(
                "MCP tool {}/{} is not granted to this session",
                req.server, req.tool
            ),
        );
    }
    let Some(tool) = gw
        .servers
        .tools()
        .iter()
        .find(|t| t.server() == req.server && t.tool() == req.tool)
    else {
        return refuse(
            StatusCode::NOT_FOUND,
            &format!("the gateway has no MCP tool {}/{}", req.server, req.tool),
        );
    };
    let call_id: String = req.call_id.chars().take(64).collect();
    let out = tool.call(req.input).await;
    tracing::info!(
        server = %req.server,
        tool = %req.tool,
        call_id = %call_id,
        request = %claims.request,
        node = %claims.node,
        is_error = out.is_error,
        "gateway call"
    );
    axum::Json(CallResponse {
        content: out.content,
        is_error: out.is_error,
    })
    .into_response()
}

pub async fn serve(
    listener: tokio::net::TcpListener,
    gateway: Gateway,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    axum::serve(listener, gateway.router())
        .with_graceful_shutdown(shutdown)
        .await
}
