#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::sync::Arc;

use aos_core::{Capability, CapabilitySet, NodeId, RequestId};
use aos_mcp::gateway::{MAX_BODY_BYTES, RemoteToolSpec};
use aos_mcp::token::now_unix;
use aos_mcp::{
    AuthConfig, EnvCredentialProxy, Gateway, GatewayClient, GatewayKey, McpConfig, McpServers,
    RemoteMcpTool, ServerConfig, SessionClaims,
};
use aos_tools::{Risk, Tool, ToolContext};
use serde_json::{Value, json};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const SECRET: &str = "tok-gateway-fake-9876/x+y=z";
const MARKER: &str = "[redacted:FAKE_SECRET]";
const KEY: &str = "fake-gateway-key-0123456789abcdef-0123";

fn script() -> String {
    concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/fake_server.sh").to_owned()
}

fn fake_with_secret() -> ServerConfig {
    let mut s = ServerConfig::stdio("bash", vec![script(), "extra".to_owned()]);
    s.env = vec!["PATH".to_owned()];
    s.timeout_secs = 5;
    s.auth = Some(AuthConfig {
        secret_env: vec!["FAKE_SECRET".to_owned()],
        ..AuthConfig::default()
    });
    s
}

fn key() -> GatewayKey {
    GatewayKey::new(KEY).unwrap()
}

fn token(grants: &[(&str, &str)], expires: u64) -> String {
    let caps = CapabilitySet(
        grants
            .iter()
            .map(|(s, t)| Capability::Mcp {
                server: (*s).to_owned(),
                tool: (*t).to_owned(),
            })
            .collect(),
    );
    key()
        .issue(&SessionClaims::new(
            RequestId::new("req-1").unwrap(),
            NodeId::new("a").unwrap(),
            1,
            &caps,
            expires,
        ))
        .unwrap()
}

fn valid(grants: &[(&str, &str)]) -> String {
    token(grants, now_unix() + 600)
}

struct Running {
    url: String,
    _stop: tokio::sync::oneshot::Sender<()>,
}

async fn start() -> Running {
    let config = McpConfig {
        servers: BTreeMap::from([("fake".to_owned(), fake_with_secret())]),
    };
    let proxy =
        EnvCredentialProxy::from_lookup(|k| (k == "FAKE_SECRET").then(|| SECRET.to_owned()));
    let servers = McpServers::connect_with(&config, &proxy).await;
    assert!(!servers.any_failed(), "{:?}", servers.servers());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let gateway = Gateway::new(key(), Arc::new(servers));
    tokio::spawn(aos_mcp::gateway::serve(listener, gateway, async {
        let _ = rx.await;
    }));
    Running { url, _stop: tx }
}

fn ctx() -> ToolContext {
    serde_json::from_value(json!({"sandbox": "sb", "root": "/w"})).unwrap()
}

async fn get_tools(url: &str, bearer: &str) -> (u16, String) {
    let resp = reqwest::Client::new()
        .get(format!("{url}/v1/tools"))
        .header("authorization", format!("Bearer {bearer}"))
        .send()
        .await
        .unwrap();
    (resp.status().as_u16(), resp.text().await.unwrap())
}

async fn post_call(url: &str, bearer: &str, body: Vec<u8>) -> (u16, String) {
    let resp = reqwest::Client::new()
        .post(format!("{url}/v1/call"))
        .header("authorization", format!("Bearer {bearer}"))
        .header("content-type", "application/json")
        .body(body)
        .send()
        .await
        .unwrap();
    (resp.status().as_u16(), resp.text().await.unwrap())
}

fn call_body(server: &str, tool: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({"server": server, "tool": tool, "input": {}, "call_id": "c1"}))
        .unwrap()
}

#[tokio::test]
async fn tools_are_filtered_by_the_token_grants_and_redacted() {
    let gw = start().await;
    let (status, body) = get_tools(&gw.url, &valid(&[("fake", "secret"), ("fake", "echo")])).await;
    assert_eq!(status, 200, "{body}");
    let listed: Value = serde_json::from_str(&body).unwrap();
    let names: Vec<&str> = listed["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["tool"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["echo", "secret"]);
    assert!(!body.contains(SECRET), "{body}");
    assert!(body.contains(MARKER), "{body}");
    let (_, all) = get_tools(&gw.url, &valid(&[("fake", "*")])).await;
    assert!(
        all.contains("\"sleep\"") && all.contains("\"secret_err\""),
        "{all}"
    );
    let (_, none) = get_tools(&gw.url, &valid(&[("other", "*")])).await;
    assert_eq!(none, r#"{"tools":[]}"#);
}

#[tokio::test]
async fn a_granted_call_returns_the_redacted_result_and_others_are_403() {
    let gw = start().await;
    let bearer = valid(&[("fake", "secret"), ("fake", "secret_err")]);
    let (status, body) = post_call(&gw.url, &bearer, call_body("fake", "secret")).await;
    assert_eq!(status, 200, "{body}");
    let out: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(out["is_error"], false);
    assert_eq!(
        out["content"],
        format!("raw={MARKER} b64={MARKER} url={MARKER}")
    );
    let (status, body) = post_call(&gw.url, &bearer, call_body("fake", "secret_err")).await;
    assert_eq!(status, 200);
    assert!(body.contains(MARKER) && !body.contains(SECRET), "{body}");
    let (status, body) = post_call(&gw.url, &bearer, call_body("fake", "echo")).await;
    assert_eq!(status, 403, "{body}");
    assert!(body.contains("fake/echo is not granted"), "{body}");
    let wide = valid(&[("fake", "*"), ("ghost", "x")]);
    let (status, _) = post_call(&gw.url, &wide, call_body("ghost", "x")).await;
    assert_eq!(status, 404);
    let (status, _) = post_call(&gw.url, &wide, b"not json".to_vec()).await;
    assert_eq!(status, 400);
}

#[tokio::test]
async fn bad_and_expired_tokens_are_401_and_never_echoed() {
    let gw = start().await;
    let expired = token(&[("fake", "*")], now_unix().saturating_sub(1));
    let other = GatewayKey::new("a-different-fake-key-0123456789abcdef")
        .unwrap()
        .issue(&SessionClaims::new(
            RequestId::new("req-1").unwrap(),
            NodeId::new("a").unwrap(),
            1,
            &CapabilitySet(vec![Capability::Mcp {
                server: "fake".into(),
                tool: "*".into(),
            }]),
            now_unix() + 600,
        ))
        .unwrap();
    for bearer in [expired.as_str(), other.as_str(), "garbage-token-value"] {
        let (status, body) = get_tools(&gw.url, bearer).await;
        assert_eq!(status, 401, "{body}");
        assert!(!body.contains(bearer), "{body}");
        let (status, body) = post_call(&gw.url, bearer, call_body("fake", "echo")).await;
        assert_eq!(status, 401, "{body}");
        assert!(!body.contains(bearer), "{body}");
    }
    let resp = reqwest::Client::new()
        .get(format!("{}/v1/tools", gw.url))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 401);
}

#[tokio::test]
async fn a_body_over_one_mib_is_refused() {
    let gw = start().await;
    let bearer = valid(&[("fake", "*")]);
    let big = json!({
        "server": "fake", "tool": "echo", "call_id": "c",
        "input": {"x": "y".repeat(MAX_BODY_BYTES)}
    });
    let (status, _) = post_call(&gw.url, &bearer, serde_json::to_vec(&big).unwrap()).await;
    assert_eq!(status, 413);
}

#[tokio::test]
async fn remote_tools_mirror_the_grants_and_call_through_the_gateway() {
    let gw = start().await;
    let client = Arc::new(
        GatewayClient::new(&gw.url, &valid(&[("fake", "secret"), ("fake", "echo")])).unwrap(),
    );
    assert!(!format!("{client:?}").contains("Bearer"));
    let tools = client.tools().await.unwrap();
    let specs: Vec<_> = tools.iter().map(|t| t.spec()).collect();
    let names: Vec<&str> = specs.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["mcp__fake__echo", "mcp__fake__secret"]);
    assert!(specs.iter().all(|s| !s.strict));
    assert_eq!(specs[0].risk, Risk::Irreversible);
    assert_eq!(
        tools[1].capability(),
        Some(Capability::Mcp {
            server: "fake".into(),
            tool: "secret".into()
        })
    );
    let out = tools[1].execute(&ctx(), json!({})).await.unwrap();
    assert!(!out.is_error, "{}", out.content);
    assert_eq!(
        out.content,
        format!("raw={MARKER} b64={MARKER} url={MARKER}")
    );
    let mut denied = ctx();
    denied.caps = Some(CapabilitySet(vec![Capability::Mcp {
        server: "fake".into(),
        tool: "echo".into(),
    }]));
    let out = tools[1].execute(&denied, json!({})).await.unwrap();
    assert!(out.is_error && out.content.contains("nothing was sent"));
    let out = tools[0].execute(&ctx(), json!([1])).await.unwrap();
    assert!(out.is_error && out.content.contains("JSON object"));
}

fn spec(server: &str, tool: &str, risk: &str) -> RemoteToolSpec {
    RemoteToolSpec {
        server: server.into(),
        tool: tool.into(),
        description: "d".into(),
        input_schema: json!("not an object"),
        risk: risk.into(),
    }
}

async fn status_tool(status: u16, body: Value) -> (MockServer, RemoteMcpTool) {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/call"))
        .respond_with(ResponseTemplate::new(status).set_body_json(body))
        .mount(&server)
        .await;
    let client = Arc::new(GatewayClient::new(&server.uri(), "fake-session-token").unwrap());
    let tool = RemoteMcpTool::new(client, spec("s", "t", "read_only")).unwrap();
    (server, tool)
}

#[tokio::test]
async fn remote_errors_map_to_tool_errors_with_the_reason() {
    let cases = [
        (
            500,
            json!({"error": "boom"}),
            "HTTP 500: boom; the call may or may not have taken effect",
        ),
        (
            401,
            json!({"error": "expired"}),
            "the gateway refused the session token: expired",
        ),
        (
            403,
            json!({"error": "s/t is not granted"}),
            "not granted: s/t is not granted",
        ),
        (404, json!({"error": "no tool"}), "HTTP 404: no tool"),
        (
            200,
            json!({"unexpected": 1}),
            "the gateway sent an unreadable result; the call may or may not have taken effect",
        ),
    ];
    for (status, body, want) in cases {
        let (server, tool) = status_tool(status, body).await;
        let out = tool.execute(&ctx(), json!({})).await.unwrap();
        assert!(out.is_error, "{status}");
        assert_eq!(out.content, format!("MCP tool s/t via the gateway: {want}"));
        let sent = &server.received_requests().await.unwrap()[0];
        assert_eq!(
            sent.headers.get("authorization").unwrap(),
            "Bearer fake-session-token"
        );
        assert!(!out.content.contains("fake-session-token"));
    }
    let (_server, ok) =
        status_tool(200, json!({"content": "fine", "is_error": false, "x": 1})).await;
    assert_eq!(ok.spec().risk, Risk::ReadOnly);
    assert_eq!(ok.spec().input_schema, json!({"type": "object"}));
    let out = ok.execute(&ctx(), json!({"a": 1})).await.unwrap();
    assert_eq!((out.content.as_str(), out.is_error), ("fine", false));
    let unknown = RemoteMcpTool::new(
        Arc::new(GatewayClient::new("http://127.0.0.1:9", "t").unwrap()),
        spec("s", "t", "something_new"),
    )
    .unwrap();
    assert_eq!(unknown.spec().risk, Risk::Irreversible);
    assert!(
        RemoteMcpTool::new(
            Arc::new(GatewayClient::new("http://127.0.0.1:9", "t").unwrap()),
            spec("s", "bad.name", "read_only"),
        )
        .is_none()
    );
}

#[tokio::test]
async fn a_dead_gateway_is_a_tool_error_and_listing_fails_with_the_status() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let client = Arc::new(GatewayClient::new(&url, "fake-session-token").unwrap());
    let tool = RemoteMcpTool::new(client.clone(), spec("s", "t", "")).unwrap();
    let out = tool.execute(&ctx(), json!({})).await.unwrap();
    assert!(out.is_error);
    assert!(
        out.content
            .contains("MCP tool s/t via the gateway: cannot reach the gateway"),
        "{}",
        out.content
    );
    assert!(client.list().await.is_err());
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/tools"))
        .respond_with(ResponseTemplate::new(401).set_body_json(json!({"error": "expired"})))
        .mount(&server)
        .await;
    let err = Arc::new(GatewayClient::new(&server.uri(), "fake-session-token").unwrap())
        .tools()
        .await
        .err()
        .unwrap()
        .to_string();
    assert!(err.contains("HTTP 401: expired"), "{err}");
    for bad in ["ftp://h", "http://", "http://u:p@h", "h:1"] {
        assert!(GatewayClient::new(bad, "t").is_err(), "{bad}");
    }
}
