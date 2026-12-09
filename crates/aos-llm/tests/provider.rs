#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::time::Duration;

use aos_core::{MicroUsd, ModelRef, ProviderId};
use aos_llm::retry::RetryPolicy;
use aos_llm::{AnthropicProvider, ApiKey, ClientConfig};
use aos_model::{
    ChatMessage, ChatRequest, Cost, Error, ModelProvider, Part, Role, SpendError, SpendLedger,
    SpendLimit, StopReason,
};
use serde_json::Value;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const MESSAGES: &str = "/v1/messages";

fn ledger(cap: u64) -> Arc<SpendLedger> {
    Arc::new(SpendLedger::new(SpendLimit {
        cap: MicroUsd(cap),
        max_requests_per_minute: 1_000,
    }))
}

fn provider(server: &MockServer, streaming: bool) -> AnthropicProvider {
    provider_with(server, streaming, ledger(1_000_000_000))
}

fn provider_with(
    server: &MockServer,
    streaming: bool,
    ledger: Arc<SpendLedger>,
) -> AnthropicProvider {
    let config = ClientConfig {
        base_url: server.uri(),
        timeout: Duration::from_secs(5),
        retry: RetryPolicy {
            max_retries: 0,
            base_delay: Duration::from_millis(1),
            max_delay: Duration::from_millis(5),
            max_retry_after: Duration::from_secs(60),
        },
    };
    let key = ApiKey::from_lookup(|_| Some("sk-test".to_owned())).unwrap();
    let mut p = AnthropicProvider::new(config, key, ledger).unwrap();
    p.streaming = streaming;
    p
}

fn fixture(rel: &str) -> String {
    let p = format!("{}/tests/fixtures/{rel}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(p).unwrap()
}

fn mref(provider: &str, model: &str) -> ModelRef {
    ModelRef::new(ProviderId::new(provider).unwrap(), model).unwrap()
}

fn request(model: ModelRef) -> ChatRequest {
    ChatRequest {
        model,
        system: vec![],
        messages: vec![ChatMessage {
            role: Role::User,
            parts: vec![Part::Text { text: "hi".into() }],
        }],
        tools: vec![],
        max_output_tokens: 256,
        effort: None,
        output_schema: None,
        cache: vec![],
        advisor: None,
    }
}

fn sonnet() -> ModelRef {
    mref("anthropic", "claude-sonnet-5-5")
}

async fn mock_json(server: &MockServer, p: &str, body: String) {
    Mock::given(method("POST"))
        .and(path(p))
        .respond_with(ResponseTemplate::new(200).set_body_raw(body, "application/json"))
        .mount(server)
        .await;
}

async fn mount_count_tokens(server: &MockServer) {
    mock_json(
        server,
        "/v1/messages/count_tokens",
        fixture("count_tokens/response.json"),
    )
    .await;
}

async fn message_requests(server: &MockServer) -> Vec<wiremock::Request> {
    server
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .filter(|r| r.url.path() == MESSAGES)
        .collect()
}

#[tokio::test]
async fn provider_is_dyn_compatible() {
    let server = MockServer::start().await;
    let p: Arc<dyn ModelProvider> = Arc::new(provider(&server, true));
    assert_eq!(p.provider().as_str(), "anthropic");
    assert!(p.capabilities("claude-opus-5-5").is_some());
    assert!(p.capabilities("claude-unknown-9").is_none());
}

#[tokio::test]
async fn send_streams_and_accumulates() {
    let server = MockServer::start().await;
    mount_count_tokens(&server).await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(fixture("sse/text.sse"), "text/event-stream"),
        )
        .mount(&server)
        .await;
    let p = provider(&server, true);
    let resp = p.send(request(sonnet())).await.unwrap();
    assert_eq!(resp.model, sonnet());
    assert_eq!(resp.stop, StopReason::EndTurn);
    assert!(matches!(&resp.parts[0], Part::Text { text } if text.starts_with("Hello")));
    let reqs = message_requests(&server).await;
    let body: Value = serde_json::from_slice(&reqs[0].body).unwrap();
    assert_eq!(body["stream"], Value::Bool(true));
}

#[tokio::test]
async fn send_non_streaming_mode() {
    let server = MockServer::start().await;
    mount_count_tokens(&server).await;
    mock_json(
        &server,
        "/v1/messages",
        fixture("messages/response_text.json"),
    )
    .await;
    let p = provider(&server, false);
    let resp = p.send(request(sonnet())).await.unwrap();
    assert_eq!(
        resp.parts,
        vec![Part::Text {
            text: "Hello! How can I help?".into()
        }]
    );
    let reqs = message_requests(&server).await;
    let body: Value = serde_json::from_slice(&reqs[0].body).unwrap();
    assert_ne!(body["stream"], Value::Bool(true));
    assert_eq!(body["output_config"]["effort"], "high");
}

#[tokio::test]
async fn count_tokens_via_provider() {
    let server = MockServer::start().await;
    mount_count_tokens(&server).await;
    let p = provider(&server, true);
    assert_eq!(p.count_tokens(request(sonnet())).await.unwrap(), 2095);
}

#[tokio::test]
async fn response_cost_is_priced() {
    let server = MockServer::start().await;
    mount_count_tokens(&server).await;
    mock_json(
        &server,
        "/v1/messages",
        fixture("messages/response_text.json"),
    )
    .await;
    let p = provider(&server, false);
    let resp = p.send(request(sonnet())).await.unwrap();
    assert!(matches!(resp.cost, Cost::Priced(c) if c.0 > 0));
    assert!(resp.usage.input > 0 && resp.usage.output > 0);
}

#[tokio::test]
async fn wrong_provider_rejected_without_request() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&server)
        .await;
    let p = provider(&server, true);
    let err = p
        .send(request(mref("gemini", "claude-sonnet-5-5")))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::WrongProvider { .. }), "{err:?}");
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn thinking_round_trips_as_opaque() {
    let server = MockServer::start().await;
    mount_count_tokens(&server).await;
    mock_json(
        &server,
        "/v1/messages",
        fixture("messages/response_thinking.json"),
    )
    .await;
    let p = provider(&server, false);
    let first = p.send(request(sonnet())).await.unwrap();
    assert!(matches!(first.parts[0], Part::Opaque { .. }));
    assert!(matches!(first.parts[1], Part::Opaque { .. }));

    let mut next = request(sonnet());
    next.messages.push(ChatMessage {
        role: Role::Assistant,
        parts: first.parts.clone(),
    });
    next.messages.push(ChatMessage {
        role: Role::User,
        parts: vec![Part::Text {
            text: "more".into(),
        }],
    });
    p.send(next).await.unwrap();

    let raw: Value = serde_json::from_str(&fixture("messages/response_thinking.json")).unwrap();
    let reqs = message_requests(&server).await;
    let body: Value = serde_json::from_slice(&reqs[1].body).unwrap();
    assert_eq!(body["messages"][1]["content"], raw["content"]);
}

#[tokio::test]
async fn foreign_opaque_rejected_without_request() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&server)
        .await;
    let p = provider(&server, true);
    let mut req = request(sonnet());
    req.messages.push(ChatMessage {
        role: Role::Assistant,
        parts: vec![Part::Opaque {
            model: mref("anthropic", "claude-opus-5-5"),
            raw: serde_json::json!({"type": "thinking", "thinking": "x", "signature": "s"}),
        }],
    });
    req.messages.push(ChatMessage {
        role: Role::User,
        parts: vec![Part::Text { text: "go".into() }],
    });
    let err = p.send(req).await.unwrap_err();
    assert!(matches!(err, Error::ForeignOpaque { .. }), "{err:?}");
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn provider_over_cap_is_spend_error() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&server)
        .await;
    for streaming in [true, false] {
        let p = provider_with(&server, streaming, ledger(1));
        let err = p.send(request(sonnet())).await.unwrap_err();
        assert!(
            matches!(err, Error::Spend(SpendError::BudgetExceeded { .. })),
            "{err:?}"
        );
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

async fn advisor_provider(server: &MockServer) -> AnthropicProvider {
    mount_count_tokens(server).await;
    mock_json(
        server,
        "/v1/messages",
        fixture("messages/response_advisor.json"),
    )
    .await;
    provider(server, false)
}

fn advised_request() -> ChatRequest {
    let mut req = request(sonnet());
    req.advisor = Some(mref("anthropic", "claude-opus-5-5"));
    req
}

#[tokio::test]
async fn advisor_request_carries_tool_and_beta() {
    let server = MockServer::start().await;
    let p = advisor_provider(&server).await;
    let resp = p.send(advised_request()).await.unwrap();
    assert_eq!(resp.stop, StopReason::EndTurn);
    let reqs = message_requests(&server).await;
    let body: Value = serde_json::from_slice(&reqs[0].body).unwrap();
    let advisor = body["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["type"] == "advisor_20260301")
        .unwrap();
    assert_eq!(advisor["name"], "advisor");
    assert_eq!(advisor["model"], "claude-opus-5-5");
    assert!(advisor["max_uses"].as_u64().unwrap() > 0);
    assert!(advisor["max_tokens"].as_u64().unwrap() > 0);
    let beta = reqs[0].headers.get("anthropic-beta").unwrap();
    assert!(beta.to_str().unwrap().contains("advisor-tool-2026-03-01"));
}

#[tokio::test]
async fn advisor_response_cost_includes_advisor_tokens() {
    let server = MockServer::start().await;
    let p = advisor_provider(&server).await;
    let resp = p.send(advised_request()).await.unwrap();
    assert_eq!(resp.cost, Cost::Priced(MicroUsd(17_000)));
}

#[tokio::test]
async fn worst_case_cost_is_priced_from_the_cost_table() {
    let server = MockServer::start().await;
    let p = provider(&server, false);
    let plain = p
        .worst_case_cost("claude-haiku-5-5", 20_000, 16_000, None)
        .unwrap();
    assert_eq!(plain, MicroUsd(12_000));
    let advised = p
        .worst_case_cost("claude-sonnet-5-5", 20_000, 16_000, Some("claude-opus-5-5"))
        .unwrap();
    assert!(
        advised
            > p.worst_case_cost("claude-sonnet-5-5", 20_000, 16_000, None)
                .unwrap()
    );
    assert_eq!(p.worst_case_cost("claude-future-9", 1, 1, None), None);
    assert_eq!(
        p.worst_case_cost("claude-sonnet-5-5", 1, 1, Some("claude-haiku-5-5")),
        None
    );
}

#[tokio::test]
async fn advisor_response_blocks_are_kept_opaque() {
    let server = MockServer::start().await;
    let p = advisor_provider(&server).await;
    let resp = p.send(advised_request()).await.unwrap();
    let opaque = resp
        .parts
        .iter()
        .filter(|part| matches!(part, Part::Opaque { .. }))
        .count();
    assert_eq!(opaque, 2);
    assert!(matches!(resp.cost, Cost::Priced(c) if c.0 > 0));
}

#[tokio::test]
async fn unpaired_advisor_is_rejected_without_request() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    let p = provider(&server, false);
    let mut req = request(sonnet());
    req.advisor = Some(mref("anthropic", "claude-haiku-5-5"));
    assert!(p.send(req).await.is_err());
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn sonnet_55_reports_advisor_support() {
    let server = MockServer::start().await;
    let p = provider(&server, true);
    assert!(p.capabilities("claude-sonnet-5-5").unwrap().advisor);
    assert!(p.capabilities("claude-opus-5-5").unwrap().advisor);
}
