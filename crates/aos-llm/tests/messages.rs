#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::time::Duration;

use aos_core::MicroUsd;
use aos_llm::advisor::{ADVISOR_BETA, AdvisorTool};
use aos_llm::cost::{self, PricingMode};
use aos_llm::messages::MessagesClient;
use aos_llm::model::Model;
use aos_llm::retry::RetryPolicy;
use aos_llm::transport::{ApiKey, ClientConfig, HttpClient};
use aos_llm::types::content::{ContentBlock, Message, Role};
use aos_llm::types::request::MessagesRequest;
use aos_llm::{ApiErrorKind, Error};
use aos_model::{SpendError, SpendLedger, SpendLimit};
use serde_json::Value;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const MESSAGES: &str = "/v1/messages";
const COUNT_TOKENS: &str = "/v1/messages/count_tokens";
const FIXTURE_COUNT: u64 = 2095;

fn ledger(cap: u64, rpm: u32) -> Arc<SpendLedger> {
    Arc::new(SpendLedger::new(SpendLimit {
        cap: MicroUsd(cap),
        max_requests_per_minute: rpm,
    }))
}

fn generous() -> Arc<SpendLedger> {
    ledger(1_000_000_000, 1_000)
}

fn client_with(
    server: &MockServer,
    ledger: Arc<SpendLedger>,
    max_retries: u32,
    key: &str,
) -> MessagesClient {
    let config = ClientConfig {
        base_url: server.uri(),
        timeout: Duration::from_secs(5),
        retry: RetryPolicy {
            max_retries,
            base_delay: Duration::from_millis(1),
            max_delay: Duration::from_millis(5),
            max_retry_after: Duration::from_secs(60),
        },
    };
    let key = key.to_owned();
    let key = ApiKey::from_lookup(move |_| Some(key)).unwrap();
    MessagesClient::new(HttpClient::new(config, key).unwrap(), ledger)
}

fn client(server: &MockServer) -> MessagesClient {
    client_with(server, generous(), 0, "sk-test")
}

fn user(text: &str) -> Message {
    Message {
        role: Role::User,
        content: vec![ContentBlock::text(text)],
    }
}

fn request() -> MessagesRequest {
    MessagesRequest::builder(Model::Sonnet55, 256)
        .message(user("hi"))
        .build()
        .unwrap()
}

fn output_only(req: &MessagesRequest) -> MicroUsd {
    cost::worst_case(req, 0, PricingMode::Standard).unwrap()
}

fn full_worst(req: &MessagesRequest) -> MicroUsd {
    cost::worst_case(
        req,
        cost::input_ceiling(FIXTURE_COUNT),
        PricingMode::Standard,
    )
    .unwrap()
}

fn fixture(rel: &str) -> String {
    let p = format!("{}/tests/fixtures/{rel}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(p).unwrap()
}

fn sent_body(req: &wiremock::Request) -> Value {
    serde_json::from_slice(&req.body).unwrap()
}

async fn mount_count_tokens(server: &MockServer) {
    Mock::given(method("POST"))
        .and(path(COUNT_TOKENS))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw(fixture("count_tokens/response.json"), "application/json"),
        )
        .mount(server)
        .await;
}

async fn mount_messages(server: &MockServer, template: ResponseTemplate) {
    Mock::given(method("POST"))
        .and(path(MESSAGES))
        .respond_with(template)
        .mount(server)
        .await;
}

fn text_response() -> ResponseTemplate {
    ResponseTemplate::new(200)
        .set_body_raw(fixture("messages/response_text.json"), "application/json")
}

async fn requests_to(server: &MockServer, p: &str) -> Vec<wiremock::Request> {
    server
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .filter(|r| r.url.path() == p)
        .collect()
}

#[tokio::test]
async fn create_non_streaming_returns_response() {
    let server = MockServer::start().await;
    mount_count_tokens(&server).await;
    mount_messages(&server, text_response()).await;
    let mut req = request();
    req.stream = Some(true);
    let resp = client(&server).create(&req).await.unwrap();
    assert_eq!(resp.id, "msg_01Text");
    let reqs = requests_to(&server, MESSAGES).await;
    let body = sent_body(&reqs[0]);
    assert_ne!(body["stream"], Value::Bool(true));
    assert_eq!(body["max_tokens"], 256);
}

#[tokio::test]
async fn stream_to_message_accumulates_fixture() {
    let server = MockServer::start().await;
    mount_count_tokens(&server).await;
    mount_messages(
        &server,
        ResponseTemplate::new(200).set_body_raw(fixture("sse/text.sse"), "text/event-stream"),
    )
    .await;
    let msg = client(&server).stream_to_message(&request()).await.unwrap();
    let expected: Value = serde_json::from_str(&fixture("sse/text.expected.json")).unwrap();
    let got = serde_json::to_value(&msg).unwrap();
    assert_eq!(got["content"], expected["content"]);
    assert_eq!(got["id"], expected["id"]);
    let reqs = requests_to(&server, MESSAGES).await;
    assert_eq!(sent_body(&reqs[0])["stream"], Value::Bool(true));
}

#[tokio::test]
async fn stream_error_event_is_api_error() {
    let server = MockServer::start().await;
    mount_count_tokens(&server).await;
    mount_messages(
        &server,
        ResponseTemplate::new(200)
            .set_body_raw(fixture("sse/error_overloaded.sse"), "text/event-stream"),
    )
    .await;
    let err = client(&server)
        .stream_to_message(&request())
        .await
        .unwrap_err();
    let Error::Api(e) = err else {
        panic!("expected Error::Api, got {err:?}")
    };
    assert_eq!(e.kind, ApiErrorKind::Overloaded);
}

#[tokio::test]
async fn count_tokens_returns_input_tokens() {
    let server = MockServer::start().await;
    mount_count_tokens(&server).await;
    assert_eq!(
        client(&server).count_tokens(&request()).await.unwrap(),
        FIXTURE_COUNT
    );
}

#[tokio::test]
async fn count_tokens_body_has_no_max_tokens_or_stream() {
    let server = MockServer::start().await;
    mount_count_tokens(&server).await;
    let mut req = request();
    req.stream = Some(true);
    req.metadata = Some(serde_json::json!({"user_id": "u"}));
    client(&server).count_tokens(&req).await.unwrap();
    let reqs = server.received_requests().await.unwrap();
    let body = sent_body(&reqs[0]);
    let obj = body.as_object().unwrap();
    for k in ["max_tokens", "stream", "metadata"] {
        assert!(!obj.contains_key(k), "{k} present");
    }
    assert!(obj.contains_key("model") && obj.contains_key("messages"));
}

#[tokio::test]
async fn invalid_request_never_sent() {
    let server = MockServer::start().await;
    let mut req = request();
    req.messages.clear();
    let c = client(&server);
    assert!(matches!(
        c.create(&req).await,
        Err(Error::InvalidRequest(_))
    ));
    assert!(matches!(
        c.stream_to_message(&req).await,
        Err(Error::InvalidRequest(_))
    ));
    assert!(matches!(
        c.count_tokens(&req).await,
        Err(Error::InvalidRequest(_))
    ));
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn raw_methods_validate_before_io() {
    let server = MockServer::start().await;
    let mut req = request();
    req.messages.clear();
    let c = client(&server);
    assert!(matches!(
        c.create_raw(&req).await,
        Err(Error::InvalidRequest(_))
    ));
    assert!(matches!(
        c.stream_raw(&req).await,
        Err(Error::InvalidRequest(_))
    ));
    assert!(matches!(
        c.count_tokens_raw(&req).await,
        Err(Error::InvalidRequest(_))
    ));
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn create_raw_returns_body_verbatim() {
    let server = MockServer::start().await;
    mount_count_tokens(&server).await;
    mount_messages(&server, text_response()).await;
    let mut req = request();
    req.stream = Some(true);
    let got = client(&server).create_raw(&req).await.unwrap();
    let expected: Value = serde_json::from_str(&fixture("messages/response_text.json")).unwrap();
    assert_eq!(got, expected);
    let reqs = requests_to(&server, MESSAGES).await;
    assert!(sent_body(&reqs[0]).get("stream").is_none());
}

#[tokio::test]
async fn stream_raw_returns_sse_bytes_with_stream_on() {
    use futures_util::StreamExt;
    let server = MockServer::start().await;
    mount_count_tokens(&server).await;
    mount_messages(
        &server,
        ResponseTemplate::new(200).set_body_raw(fixture("sse/text.sse"), "text/event-stream"),
    )
    .await;
    let c = client(&server);
    let stream = c.stream_raw(&request()).await.unwrap();
    let mut stream = Box::pin(stream);
    let mut raw = Vec::new();
    while let Some(chunk) = stream.next().await {
        raw.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(String::from_utf8(raw).unwrap(), fixture("sse/text.sse"));
    let reqs = requests_to(&server, MESSAGES).await;
    assert_eq!(sent_body(&reqs[0])["stream"], Value::Bool(true));
}

#[tokio::test]
async fn count_tokens_raw_omits_max_tokens() {
    let server = MockServer::start().await;
    mount_count_tokens(&server).await;
    let mut req = request();
    req.stream = Some(true);
    req.metadata = Some(serde_json::json!({"user_id": "u"}));
    let got = client(&server).count_tokens_raw(&req).await.unwrap();
    let expected: Value = serde_json::from_str(&fixture("count_tokens/response.json")).unwrap();
    assert_eq!(got, expected);
    let reqs = server.received_requests().await.unwrap();
    let body = sent_body(&reqs[0]);
    let obj = body.as_object().unwrap();
    for k in ["max_tokens", "stream", "metadata"] {
        assert!(!obj.contains_key(k), "{k} present");
    }
}

#[tokio::test]
async fn advisor_request_sends_beta_header() {
    let server = MockServer::start().await;
    mount_count_tokens(&server).await;
    mount_messages(&server, text_response()).await;
    let mut advisor = AdvisorTool::new(&Model::Sonnet55, Model::Opus55).unwrap();
    advisor.max_uses = Some(2);
    advisor.max_tokens = Some(512);
    let req = MessagesRequest::builder(Model::Sonnet55, 256)
        .message(user("hi"))
        .tool(advisor)
        .build()
        .unwrap();
    let ledger = generous();
    client_with(&server, Arc::clone(&ledger), 0, "sk-test")
        .create(&req)
        .await
        .unwrap();
    let reqs = requests_to(&server, MESSAGES).await;
    let h = reqs[0].headers.get("anthropic-beta").unwrap();
    assert_eq!(h.to_str().unwrap(), ADVISOR_BETA);
    assert_eq!(ledger.charged(), full_worst(&req));
}

#[tokio::test]
async fn advisor_response_settles_to_executor_plus_advisor_cost() {
    let server = MockServer::start().await;
    mount_count_tokens(&server).await;
    mount_messages(
        &server,
        ResponseTemplate::new(200).set_body_raw(
            fixture("messages/response_advisor.json"),
            "application/json",
        ),
    )
    .await;
    let mut advisor = AdvisorTool::new(&Model::Sonnet55, Model::Opus55).unwrap();
    advisor.max_uses = Some(2);
    advisor.max_tokens = Some(512);
    let req = MessagesRequest::builder(Model::Sonnet55, 256)
        .message(user("hi"))
        .tool(advisor)
        .build()
        .unwrap();
    let ledger = generous();
    client_with(&server, Arc::clone(&ledger), 0, "sk-test")
        .create(&req)
        .await
        .unwrap();
    assert_eq!(ledger.charged(), MicroUsd(17_000));
}

#[tokio::test]
async fn over_cap_request_sends_nothing() {
    let server = MockServer::start().await;
    let req = request();
    let ledger = ledger(output_only(&req).0 - 1, 1_000);
    let c = client_with(&server, Arc::clone(&ledger), 0, "sk-test");
    let over =
        |r: &Result<_, Error>| matches!(r, Err(Error::Spend(SpendError::BudgetExceeded { .. })));
    assert!(over(&c.create(&req).await.map(|_| ())));
    assert!(over(&c.stream(&req).await.map(|_| ())));
    assert!(over(&c.stream_to_message(&req).await.map(|_| ())));
    assert!(over(&c.create_raw(&req).await.map(|_| ())));
    assert!(over(&c.stream_raw(&req).await.map(|_| ())));
    assert!(server.received_requests().await.unwrap().is_empty());
    assert_eq!(ledger.charged(), MicroUsd(0));
}

#[tokio::test]
async fn over_cap_after_count_sends_no_message() {
    let server = MockServer::start().await;
    mount_count_tokens(&server).await;
    mount_messages(&server, text_response()).await;
    let req = request();
    let cap = output_only(&req).0 + 1;
    assert!(MicroUsd(cap) < full_worst(&req));
    let ledger = ledger(cap, 1_000);
    let err = client_with(&server, Arc::clone(&ledger), 0, "sk-test")
        .create(&req)
        .await
        .unwrap_err();
    assert!(
        matches!(err, Error::Spend(SpendError::BudgetExceeded { .. })),
        "{err:?}"
    );
    let all = server.received_requests().await.unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].url.path(), COUNT_TOKENS);
    assert_eq!(ledger.charged(), MicroUsd(0));
}

#[tokio::test]
async fn create_settles_to_actual_cost() {
    let server = MockServer::start().await;
    mount_count_tokens(&server).await;
    mount_messages(&server, text_response()).await;
    let req = request();
    let ledger = generous();
    let resp = client_with(&server, Arc::clone(&ledger), 0, "sk-test")
        .create(&req)
        .await
        .unwrap();
    let actual = cost::cost(&Model::Sonnet55, &resp.usage, PricingMode::Standard).unwrap();
    assert!(actual < full_worst(&req));
    assert_eq!(ledger.charged(), actual);
}

#[tokio::test]
async fn retries_reuse_one_reservation() {
    let server = MockServer::start().await;
    mount_count_tokens(&server).await;
    Mock::given(method("POST"))
        .and(path(MESSAGES))
        .respond_with(ResponseTemplate::new(529).set_body_raw(
            r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#,
            "application/json",
        ))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    mount_messages(&server, text_response()).await;
    let req = request();
    let ledger = ledger(1_000_000_000, 1);
    let resp = client_with(&server, Arc::clone(&ledger), 2, "sk-test")
        .create(&req)
        .await
        .unwrap();
    assert_eq!(requests_to(&server, MESSAGES).await.len(), 2);
    let actual = cost::cost(&Model::Sonnet55, &resp.usage, PricingMode::Standard).unwrap();
    assert_eq!(ledger.charged(), actual);
}

#[tokio::test]
async fn error_keeps_reservation() {
    let server = MockServer::start().await;
    mount_count_tokens(&server).await;
    mount_messages(
        &server,
        ResponseTemplate::new(400).set_body_raw(
            r#"{"type":"error","error":{"type":"invalid_request_error","message":"bad"}}"#,
            "application/json",
        ),
    )
    .await;
    let req = request();
    let ledger = generous();
    let err = client_with(&server, Arc::clone(&ledger), 2, "sk-test")
        .create(&req)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Api(_)), "{err:?}");
    assert_eq!(requests_to(&server, MESSAGES).await.len(), 1);
    assert_eq!(ledger.charged(), full_worst(&req));
}

#[tokio::test]
async fn spend_error_display_has_no_key() {
    let server = MockServer::start().await;
    let req = request();
    let ledger = ledger(1, 1_000);
    let err = client_with(&server, ledger, 0, "sk-ant-test-SECRETKEY")
        .create(&req)
        .await
        .unwrap_err();
    assert!(
        matches!(err, Error::Spend(SpendError::BudgetExceeded { .. })),
        "{err:?}"
    );
    for text in [err.to_string(), format!("{err:?}")] {
        assert!(!text.contains("SECRETKEY"), "{text}");
        assert!(!text.contains("sk-ant-"), "{text}");
    }
    assert!(!err.is_retryable());
}

async fn mount_sse(server: &MockServer, name: &str) {
    mount_sse_body(server, fixture(&format!("sse/{name}"))).await;
}

async fn mount_sse_body(server: &MockServer, body: String) {
    mount_count_tokens(server).await;
    mount_messages(
        server,
        ResponseTemplate::new(200).set_body_raw(body, "text/event-stream"),
    )
    .await;
}

const SSE_START: &str = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_01X\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude-sonnet-4-5\",\"content\":[],\"stop_reason\":null,\"stop_sequence\":null,\"usage\":{\"input_tokens\":25,\"output_tokens\":1}}}\n\n";
const SSE_DELTA: &str = "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\",\"stop_sequence\":null},\"usage\":{\"output_tokens\":15}}\n\n";
const SSE_ERROR: &str = "event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}\n\n";
const SSE_STOP: &str = "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";

async fn charged_after_stream(body: String) -> (MicroUsd, MicroUsd) {
    use futures_util::StreamExt;
    let server = MockServer::start().await;
    mount_sse_body(&server, body).await;
    let req = request();
    let ledger = generous();
    let c = client_with(&server, Arc::clone(&ledger), 0, "sk-test");
    let mut s = Box::pin(c.stream(&req).await.unwrap());
    while let Some(ev) = s.next().await {
        let _ = ev;
    }
    drop(s);
    (ledger.charged(), full_worst(&req))
}

#[tokio::test]
async fn inline_complete_stream_settles() {
    let (charged, worst) = charged_after_stream([SSE_START, SSE_DELTA, SSE_STOP].concat()).await;
    assert!(charged < worst);
    assert_eq!(charged, text_usage_cost());
}

#[tokio::test]
async fn error_event_then_stop_keeps_reservation() {
    let body = [SSE_START, SSE_DELTA, SSE_ERROR, SSE_DELTA, SSE_STOP].concat();
    let (charged, worst) = charged_after_stream(body).await;
    assert_eq!(charged, worst);
}

#[tokio::test]
async fn bad_usage_merge_then_stop_keeps_reservation() {
    let bad = "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":\"many\"}}\n\n";
    let body = [SSE_START, SSE_DELTA, bad, SSE_STOP].concat();
    let (charged, worst) = charged_after_stream(body).await;
    assert_eq!(charged, worst);
}

#[tokio::test]
async fn err_item_then_stop_keeps_reservation() {
    let bad = "event: message_delta\ndata: not json\n\n";
    let body = [SSE_START, SSE_DELTA, bad, SSE_DELTA, SSE_STOP].concat();
    let (charged, worst) = charged_after_stream(body).await;
    assert_eq!(charged, worst);
}

fn text_usage_cost() -> MicroUsd {
    let expected: aos_llm::types::response::MessageResponse =
        serde_json::from_str(&fixture("sse/text.expected.json")).unwrap();
    cost::cost(&Model::Sonnet55, &expected.usage, PricingMode::Standard).unwrap()
}

#[tokio::test]
async fn stream_settles_on_message_stop() {
    use futures_util::StreamExt;
    let server = MockServer::start().await;
    mount_sse(&server, "text.sse").await;
    let req = request();
    let ledger = generous();
    let c = client_with(&server, Arc::clone(&ledger), 0, "sk-test");
    let mut s = Box::pin(c.stream(&req).await.unwrap());
    while let Some(ev) = s.next().await {
        ev.unwrap();
    }
    assert!(text_usage_cost() < full_worst(&req));
    assert_eq!(ledger.charged(), text_usage_cost());
}

#[tokio::test]
async fn stream_error_keeps_reservation() {
    use futures_util::StreamExt;
    let server = MockServer::start().await;
    mount_sse(&server, "error_overloaded.sse").await;
    let req = request();
    let ledger = generous();
    let c = client_with(&server, Arc::clone(&ledger), 0, "sk-test");
    let mut s = Box::pin(c.stream(&req).await.unwrap());
    while let Some(ev) = s.next().await {
        let _ = ev;
    }
    drop(s);
    assert_eq!(ledger.charged(), full_worst(&req));
}

#[tokio::test]
async fn stream_dropped_early_keeps_reservation() {
    use futures_util::StreamExt;
    let server = MockServer::start().await;
    mount_sse(&server, "text.sse").await;
    let req = request();
    let ledger = generous();
    let c = client_with(&server, Arc::clone(&ledger), 0, "sk-test");
    let mut s = Box::pin(c.stream(&req).await.unwrap());
    s.next().await.unwrap().unwrap();
    drop(s);
    assert_eq!(ledger.charged(), full_worst(&req));
}

#[tokio::test]
async fn stream_to_message_settles() {
    let server = MockServer::start().await;
    mount_sse(&server, "text.sse").await;
    let ledger = generous();
    let c = client_with(&server, Arc::clone(&ledger), 0, "sk-test");
    c.stream_to_message(&request()).await.unwrap();
    assert_eq!(ledger.charged(), text_usage_cost());
}

fn long_request() -> MessagesRequest {
    MessagesRequest::builder(Model::Sonnet55, 16_000)
        .message(user("hi"))
        .build()
        .unwrap()
}

fn worst_at(req: &MessagesRequest, max_tokens: u32) -> MicroUsd {
    let mut r = req.clone();
    r.max_tokens = max_tokens;
    full_worst(&r)
}

fn without_max_tokens(mut body: Value) -> Value {
    if let Value::Object(map) = &mut body {
        map.remove("max_tokens");
        map.remove("stream");
    }
    body
}

#[tokio::test]
async fn call_over_the_budget_is_sent_with_lowered_max_tokens() {
    let server = MockServer::start().await;
    mount_count_tokens(&server).await;
    mount_messages(&server, text_response()).await;
    let req = long_request();
    let ledger = ledger(worst_at(&req, 8_000).0, 1_000);
    let resp = client_with(&server, Arc::clone(&ledger), 0, "sk-test")
        .create(&req)
        .await
        .unwrap();
    let sent = requests_to(&server, MESSAGES).await;
    assert_eq!(sent.len(), 1);
    let body = sent_body(&sent[0]);
    assert_eq!(body["max_tokens"], 8_000);
    assert_eq!(
        without_max_tokens(body),
        without_max_tokens(serde_json::to_value(&req).unwrap())
    );
    let actual = cost::cost(&Model::Sonnet55, &resp.usage, PricingMode::Standard).unwrap();
    assert_eq!(ledger.charged(), actual);
}

#[tokio::test]
async fn attempt_scope_lowers_max_tokens_and_settles_on_usage() {
    let server = MockServer::start().await;
    mount_count_tokens(&server).await;
    mount_messages(&server, text_response()).await;
    let req = long_request();
    let ledger = generous();
    let scope = ledger.begin_attempt(worst_at(&req, 4_000));
    let resp = client_with(&server, Arc::clone(&ledger), 0, "sk-test")
        .create(&req)
        .await
        .unwrap();
    let sent = requests_to(&server, MESSAGES).await;
    assert_eq!(sent_body(&sent[0])["max_tokens"], 4_000);
    let actual = cost::cost(&Model::Sonnet55, &resp.usage, PricingMode::Standard).unwrap();
    assert_eq!(scope.charged(), actual);
    assert!(!scope.cap_refused());
}

#[tokio::test]
async fn call_whose_floor_does_not_fit_is_refused_before_the_message() {
    let server = MockServer::start().await;
    mount_count_tokens(&server).await;
    mount_messages(&server, text_response()).await;
    let req = long_request();
    let floor = cost::MIN_CLAMPED_MAX_TOKENS;
    let ledger = ledger(worst_at(&req, floor).0 - 1, 1_000);
    let err = client_with(&server, Arc::clone(&ledger), 0, "sk-test")
        .create(&req)
        .await
        .unwrap_err();
    assert!(
        matches!(err, Error::Spend(SpendError::BudgetExceeded { .. })),
        "{err:?}"
    );
    let all = server.received_requests().await.unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].url.path(), COUNT_TOKENS);
    assert_eq!(ledger.charged(), MicroUsd(0));
}

#[tokio::test]
async fn attempt_scope_refusal_below_the_floor_marks_the_scope() {
    let server = MockServer::start().await;
    mount_count_tokens(&server).await;
    mount_messages(&server, text_response()).await;
    let req = long_request();
    let ledger = generous();
    let scope = ledger.begin_attempt(worst_at(&req, cost::MIN_CLAMPED_MAX_TOKENS - 1));
    let err = client_with(&server, Arc::clone(&ledger), 0, "sk-test")
        .create(&req)
        .await
        .unwrap_err();
    assert!(
        matches!(err, Error::Spend(SpendError::BudgetExceeded { .. })),
        "{err:?}"
    );
    assert!(scope.cap_refused());
    assert!(requests_to(&server, MESSAGES).await.is_empty());
}

#[tokio::test]
async fn floor_output_over_the_remaining_budget_sends_nothing() {
    let server = MockServer::start().await;
    let req = long_request();
    let mut floor = req.clone();
    floor.max_tokens = cost::MIN_CLAMPED_MAX_TOKENS;
    let ledger = ledger(output_only(&floor).0 - 1, 1_000);
    let err = client_with(&server, Arc::clone(&ledger), 0, "sk-test")
        .create(&req)
        .await
        .unwrap_err();
    assert!(
        matches!(err, Error::Spend(SpendError::BudgetExceeded { .. })),
        "{err:?}"
    );
    assert!(server.received_requests().await.unwrap().is_empty());
}
