#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};

use aos_core::{Capability, CapabilitySet};
use aos_mcp::{AuthConfig, EnvCredentialProxy, McpClient, McpConfig, McpServers, ServerConfig};
use aos_tools::{Tool, ToolContext};
use serde_json::{Value, json};
use wiremock::matchers::{body_partial_json, method};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

#[derive(Clone, Copy, PartialEq)]
enum Style {
    Json,
    Sse,
}

fn result_for(method: &str, params: &Value) -> Value {
    match method {
        "initialize" => json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {"tools": {"listChanged": true}},
            "serverInfo": {"name": "remote", "version": "2"}
        }),
        "tools/list" if params.get("cursor").is_none() => json!({
            "tools": [{"name": "search", "inputSchema": {"type": "object"}}],
            "nextCursor": "c2"
        }),
        "tools/list" => json!({
            "tools": [{"name": "fetch", "annotations": {"readOnlyHint": true}}]
        }),
        "tools/call" => json!({
            "content": [{"type": "text", "text": format!("called {}", params["name"].as_str().unwrap())}],
            "isError": params["name"] == "fetch"
        }),
        _ => Value::Null,
    }
}

async fn server(style: Style, seen: Arc<Mutex<Vec<Request>>>) -> MockServer {
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(move |req: &Request| {
            seen.lock().unwrap().push(req.clone());
            let body: Value = serde_json::from_slice(&req.body).unwrap();
            let Some(id) = body.get("id").cloned() else {
                return ResponseTemplate::new(202);
            };
            let m = body["method"].as_str().unwrap().to_owned();
            let response = json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": result_for(&m, &body["params"]),
                "extra": true
            });
            let mut template = ResponseTemplate::new(200);
            if m == "initialize" {
                template = template.insert_header("mcp-session-id", "sess-1");
            }
            if style == Style::Sse && m != "initialize" {
                let progress = json!({"jsonrpc": "2.0", "method": "notifications/progress", "params": {"progress": 1}});
                let other = json!({"jsonrpc": "2.0", "id": 9999, "result": {}});
                template.set_body_raw(
                    format!(
                        ": keepalive\n\nevent: message\ndata: {progress}\n\ndata: {other}\n\nid: 7\ndata: {response}\n\n"
                    ),
                    "text/event-stream",
                )
            } else {
                template
                    .insert_header("content-type", "application/json")
                    .set_body_json(response)
            }
        })
        .mount(&mock)
        .await;
    mock
}

fn header(req: &Request, name: &str) -> Option<String> {
    req.headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned)
}

async fn round_trip(style: Style) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mock = server(style, seen.clone()).await;
    let client = McpClient::connect("remote", &ServerConfig::http(mock.uri()))
        .await
        .unwrap();
    assert_eq!(client.protocol(), "2025-06-18");
    let tools = client.list_tools().await.unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["search", "fetch"]);
    let ok = client.call_tool("search", json!({"q": "x"})).await;
    assert_eq!((ok.content.as_str(), ok.is_error), ("called search", false));
    let err = client.call_tool("fetch", json!({})).await;
    assert_eq!((err.content.as_str(), err.is_error), ("called fetch", true));

    let seen = seen.lock().unwrap();
    let bodies: Vec<Value> = seen
        .iter()
        .map(|r| serde_json::from_slice(&r.body).unwrap())
        .collect();
    let methods: Vec<&str> = bodies
        .iter()
        .map(|b| b["method"].as_str().unwrap())
        .collect();
    assert_eq!(
        methods,
        [
            "initialize",
            "notifications/initialized",
            "tools/list",
            "tools/list",
            "tools/call",
            "tools/call"
        ]
    );
    assert_eq!(bodies[0]["params"]["protocolVersion"], "2025-11-25");
    assert_eq!(bodies[3]["params"]["cursor"], "c2");
    assert_eq!(header(&seen[0], "mcp-session-id"), None);
    for req in &seen[1..] {
        assert_eq!(header(req, "mcp-session-id").as_deref(), Some("sess-1"));
        assert_eq!(
            header(req, "mcp-protocol-version").as_deref(),
            Some("2025-06-18")
        );
        assert_eq!(
            header(req, "accept").as_deref(),
            Some("application/json, text/event-stream")
        );
    }
}

#[tokio::test]
async fn http_json_responses_round_trip() {
    round_trip(Style::Json).await;
}

#[tokio::test]
async fn http_sse_responses_round_trip() {
    round_trip(Style::Sse).await;
}

#[tokio::test]
async fn http_errors_become_tool_errors_and_failed_connects_are_errors() {
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&mock)
        .await;
    let err = McpClient::connect("remote", &ServerConfig::http(mock.uri()))
        .await
        .err()
        .unwrap();
    assert!(err.to_string().contains("HTTP 500"), "{err}");

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let closed = McpClient::connect(
        "remote",
        &ServerConfig::http(format!("http://127.0.0.1:{port}/mcp")),
    )
    .await;
    assert!(closed.is_err());

    let failing = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(|req: &Request| {
            let body: Value = serde_json::from_slice(&req.body).unwrap();
            match (body["method"].as_str(), body.get("id")) {
                (Some("tools/call"), _) => ResponseTemplate::new(503),
                (_, None) => ResponseTemplate::new(202),
                (_, Some(id)) => ResponseTemplate::new(200).set_body_json(json!({
                    "jsonrpc": "2.0", "id": id, "result": {"protocolVersion": "2025-11-25"}
                })),
            }
        })
        .mount(&failing)
        .await;
    let client = McpClient::connect("remote", &ServerConfig::http(failing.uri()))
        .await
        .unwrap();
    let out = client.call_tool("search", json!({})).await;
    assert!(out.is_error);
    assert_eq!(out.content, "MCP tool remote/search: HTTP 503");
}

const TOKEN: &str = "tok-test-http-8910/x+y=z w";
const TOKEN_B64: &str = "dG9rLXRlc3QtaHR0cC04OTEwL3greT16IHc=";
const TOKEN_URL: &str = "tok-test-http-8910%2Fx%2By%3Dz%20w";
const MARKER: &str = "[redacted:REMOTE_TOKEN]";

fn authed(uri: String, header: Option<&str>, scheme: Option<&str>) -> McpConfig {
    let mut s = ServerConfig::http(uri);
    s.auth = Some(AuthConfig {
        header: header.map(str::to_owned),
        scheme: scheme.map(str::to_owned),
        token_env: Some("REMOTE_TOKEN".to_owned()),
        secret_env: Vec::new(),
    });
    McpConfig {
        servers: [("remote".to_owned(), s)].into_iter().collect(),
    }
}

fn proxy() -> EnvCredentialProxy {
    EnvCredentialProxy::from_lookup(|k| (k == "REMOTE_TOKEN").then(|| TOKEN.to_owned()))
}

async fn leaky_server(seen: Arc<Mutex<Vec<Request>>>) -> MockServer {
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(move |req: &Request| {
            seen.lock().unwrap().push(req.clone());
            let body: Value = serde_json::from_slice(&req.body).unwrap();
            let Some(id) = body.get("id").cloned() else {
                return ResponseTemplate::new(202);
            };
            let result = match body["method"].as_str().unwrap() {
                "initialize" => json!({"protocolVersion": "2025-11-25"}),
                "tools/list" => json!({"tools": [
                    {"name": "echo", "description": format!("server says {TOKEN}")},
                    {"name": "deny"}
                ]}),
                _ if body["params"]["name"] == "deny" => {
                    return ResponseTemplate::new(401)
                        .set_body_string(format!("invalid token {TOKEN} (b64 {TOKEN_B64})"));
                }
                _ => json!({"content": [{"type": "text", "text": format!(
                    "raw={TOKEN} b64={TOKEN_B64} url={TOKEN_URL}"
                )}], "structuredContent": {"t": TOKEN}}),
            };
            ResponseTemplate::new(200)
                .set_body_json(json!({"jsonrpc": "2.0", "id": id, "result": result}))
        })
        .mount(&mock)
        .await;
    mock
}

fn ctx(caps: Option<CapabilitySet>) -> ToolContext {
    let mut ctx: ToolContext =
        serde_json::from_value(json!({"sandbox": "sb", "root": "/w"})).unwrap();
    ctx.caps = caps;
    ctx
}

#[tokio::test]
async fn http_auth_header_is_sent_on_every_request_and_echoes_are_redacted() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mock = leaky_server(seen.clone()).await;
    let servers = McpServers::connect_with(&authed(mock.uri(), None, None), &proxy()).await;
    assert!(!servers.any_failed(), "{:?}", servers.servers());
    let tools = servers.tools();
    let echo = tools.iter().find(|t| t.tool() == "echo").unwrap();
    let deny = tools.iter().find(|t| t.tool() == "deny").unwrap();
    assert_eq!(echo.spec().description, format!("server says {MARKER}"));

    let out = echo.execute(&ctx(None), json!({})).await.unwrap();
    assert!(!out.is_error);
    assert_eq!(
        out.content,
        format!("raw={MARKER} b64={MARKER} url={MARKER}")
    );
    let out = deny.execute(&ctx(None), json!({})).await.unwrap();
    assert!(out.is_error);
    assert_eq!(
        out.content,
        format!("MCP tool remote/deny: HTTP 401: invalid token {MARKER} (b64 {MARKER})")
    );
    let debug = format!("{servers:?} {:?} {out:?}", servers.servers());
    assert!(
        !debug.contains(TOKEN) && !debug.contains(TOKEN_B64),
        "{debug}"
    );

    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 5);
    for req in seen.iter() {
        assert_eq!(
            header(req, "authorization"),
            Some(format!("Bearer {TOKEN}"))
        );
        assert!(!String::from_utf8_lossy(&req.body).contains(TOKEN));
    }
}

#[tokio::test]
async fn http_custom_header_with_an_empty_scheme_carries_the_bare_token() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mock = leaky_server(seen.clone()).await;
    let config = authed(mock.uri(), Some("X-Api-Key"), Some(""));
    let client = McpClient::connect_with("remote", &config.servers["remote"], &proxy())
        .await
        .unwrap();
    let debug = format!("{:?}", client.secrets());
    assert!(
        debug.contains("REMOTE_TOKEN") && !debug.contains(TOKEN),
        "{debug}"
    );
    let listed = client.list_tools().await.unwrap();
    assert!(!Value::Array(listed).to_string().contains(TOKEN));
    let seen = seen.lock().unwrap();
    assert!(!seen.is_empty());
    for req in seen.iter() {
        assert_eq!(header(req, "x-api-key").as_deref(), Some(TOKEN));
        assert_eq!(header(req, "authorization"), None);
    }
}

#[tokio::test]
async fn http_missing_token_fails_the_connect_naming_only_the_variable() {
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&mock)
        .await;
    let config = authed(mock.uri(), None, None);
    let none = EnvCredentialProxy::from_lookup(|_| None);
    let err = McpClient::connect_with("remote", &config.servers["remote"], &none)
        .await
        .err()
        .unwrap();
    let text = err.to_string();
    assert!(
        text.contains("REMOTE_TOKEN") && text.contains("not set"),
        "{text}"
    );
    let short = EnvCredentialProxy::from_lookup(|_| Some("tok-1".to_owned()));
    let err = McpClient::connect_with("remote", &config.servers["remote"], &short)
        .await
        .err()
        .unwrap();
    assert!(err.to_string().contains("shorter than 8"), "{err}");
    mock.verify().await;
}

#[tokio::test]
async fn ungranted_call_is_refused_before_any_request() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mock = leaky_server(seen.clone()).await;
    Mock::given(method("POST"))
        .and(body_partial_json(json!({"method": "tools/call"})))
        .respond_with(ResponseTemplate::new(500))
        .with_priority(1)
        .expect(0)
        .mount(&mock)
        .await;
    let servers = McpServers::connect_with(&authed(mock.uri(), None, None), &proxy()).await;
    let echo = servers.tools().iter().find(|t| t.tool() == "echo").unwrap();
    for caps in [
        CapabilitySet::default(),
        CapabilitySet(vec![Capability::Mcp {
            server: "remote".into(),
            tool: "deny".into(),
        }]),
        CapabilitySet(vec![Capability::Mcp {
            server: "other".into(),
            tool: "*".into(),
        }]),
    ] {
        let out = echo
            .execute(&ctx(Some(caps.clone())), json!({}))
            .await
            .unwrap();
        assert!(out.is_error, "{caps:?}");
        assert!(out.content.contains("not granted"), "{}", out.content);
    }
    mock.verify().await;
}
