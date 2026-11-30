#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use aos_llm::advisor::{ADVISOR_BETA, AdvisorTool};
use aos_llm::messages::MessagesClient;
use aos_llm::model::Model;
use aos_llm::retry::RetryPolicy;
use aos_llm::transport::{ApiKey, ClientConfig, HttpClient};
use aos_llm::types::content::{ContentBlock, Message, Role};
use aos_llm::types::request::MessagesRequest;
use aos_llm::{ApiErrorKind, Error};
use serde_json::Value;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn client(server: &MockServer) -> MessagesClient {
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
    MessagesClient::new(HttpClient::new(config, key).unwrap())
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

fn fixture(rel: &str) -> String {
    let p = format!("{}/tests/fixtures/{rel}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(p).unwrap()
}

fn sent_body(req: &wiremock::Request) -> Value {
    serde_json::from_slice(&req.body).unwrap()
}

#[tokio::test]
async fn create_non_streaming_returns_response() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw(fixture("messages/response_text.json"), "application/json"),
        )
        .mount(&server)
        .await;
    let mut req = request();
    req.stream = Some(true);
    let resp = client(&server).create(&req).await.unwrap();
    assert_eq!(resp.id, "msg_01Text");
    let reqs = server.received_requests().await.unwrap();
    let body = sent_body(&reqs[0]);
    assert_ne!(body["stream"], Value::Bool(true));
    assert_eq!(body["max_tokens"], 256);
}

#[tokio::test]
async fn stream_to_message_accumulates_fixture() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(fixture("sse/text.sse"), "text/event-stream"),
        )
        .mount(&server)
        .await;
    let msg = client(&server).stream_to_message(&request()).await.unwrap();
    let expected: Value = serde_json::from_str(&fixture("sse/text.expected.json")).unwrap();
    let got = serde_json::to_value(&msg).unwrap();
    assert_eq!(got["content"], expected["content"]);
    assert_eq!(got["id"], expected["id"]);
    let reqs = server.received_requests().await.unwrap();
    assert_eq!(sent_body(&reqs[0])["stream"], Value::Bool(true));
}

#[tokio::test]
async fn stream_error_event_is_api_error() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw(fixture("sse/error_overloaded.sse"), "text/event-stream"),
        )
        .mount(&server)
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
    Mock::given(method("POST"))
        .and(path("/v1/messages/count_tokens"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw(fixture("count_tokens/response.json"), "application/json"),
        )
        .mount(&server)
        .await;
    assert_eq!(
        client(&server).count_tokens(&request()).await.unwrap(),
        2095
    );
}

#[tokio::test]
async fn count_tokens_body_has_no_max_tokens_or_stream() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages/count_tokens"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw(fixture("count_tokens/response.json"), "application/json"),
        )
        .mount(&server)
        .await;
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
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw(fixture("messages/response_text.json"), "application/json"),
        )
        .mount(&server)
        .await;
    let mut req = request();
    req.stream = Some(true);
    let got = client(&server).create_raw(&req).await.unwrap();
    let expected: Value = serde_json::from_str(&fixture("messages/response_text.json")).unwrap();
    assert_eq!(got, expected);
    let reqs = server.received_requests().await.unwrap();
    assert!(sent_body(&reqs[0]).get("stream").is_none());
}

#[tokio::test]
async fn stream_raw_returns_sse_bytes_with_stream_on() {
    use futures_util::StreamExt;
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(fixture("sse/text.sse"), "text/event-stream"),
        )
        .mount(&server)
        .await;
    let c = client(&server);
    let stream = c.stream_raw(&request()).await.unwrap();
    let mut stream = Box::pin(stream);
    let mut raw = Vec::new();
    while let Some(chunk) = stream.next().await {
        raw.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(String::from_utf8(raw).unwrap(), fixture("sse/text.sse"));
    let reqs = server.received_requests().await.unwrap();
    assert_eq!(sent_body(&reqs[0])["stream"], Value::Bool(true));
}

#[tokio::test]
async fn count_tokens_raw_omits_max_tokens() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages/count_tokens"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw(fixture("count_tokens/response.json"), "application/json"),
        )
        .mount(&server)
        .await;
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
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw(fixture("messages/response_text.json"), "application/json"),
        )
        .mount(&server)
        .await;
    let advisor = AdvisorTool::new(&Model::Sonnet55, Model::Opus55).unwrap();
    let req = MessagesRequest::builder(Model::Sonnet55, 256)
        .message(user("hi"))
        .tool(advisor)
        .build()
        .unwrap();
    client(&server).create(&req).await.unwrap();
    let reqs = server.received_requests().await.unwrap();
    let h = reqs[0].headers.get("anthropic-beta").unwrap();
    assert_eq!(h.to_str().unwrap(), ADVISOR_BETA);
}
