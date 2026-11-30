#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use aos_llm::advisor::{ADVISOR_BETA, AdvisorTool};
use aos_llm::batch::{BatchClient, BatchRequest, BatchResult, ProcessingStatus};
use aos_llm::model::Model;
use aos_llm::retry::RetryPolicy;
use aos_llm::transport::{ApiKey, ClientConfig, HttpClient};
use aos_llm::types::content::{ContentBlock, Message, Role};
use aos_llm::types::request::MessagesRequest;
use futures_util::StreamExt;
use serde_json::Value;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const KEY: &str = "sk-ant-test-SECRETKEY";
const CREATED: &str = include_str!("fixtures/batch/created.json");
const ENDED: &str = include_str!("fixtures/batch/ended.json");
const RESULTS: &str = include_str!("fixtures/batch/results.jsonl");

fn client(server: &MockServer) -> BatchClient {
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
    let key = ApiKey::from_lookup(|_| Some(KEY.to_owned())).unwrap();
    BatchClient::new(HttpClient::new(config, key).unwrap())
}

fn req(id: &str) -> BatchRequest {
    let params = MessagesRequest::builder(Model::Haiku55, 64)
        .message(Message {
            role: Role::User,
            content: vec![ContentBlock::text("hi")],
        })
        .build()
        .unwrap();
    BatchRequest {
        custom_id: id.to_owned(),
        params,
    }
}

#[tokio::test]
async fn create_posts_requests_with_custom_ids() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages/batches"))
        .and(header("x-api-key", KEY))
        .respond_with(ResponseTemplate::new(200).set_body_raw(CREATED, "application/json"))
        .mount(&server)
        .await;
    let batch = client(&server)
        .create(&[req("req-a"), req("req-b")])
        .await
        .unwrap();
    assert_eq!(batch.id, "msgbatch_01Created");
    assert_eq!(batch.processing_status, ProcessingStatus::InProgress);
    let reqs = server.received_requests().await.unwrap();
    let body: Value = serde_json::from_slice(&reqs[0].body).unwrap();
    let items = body["requests"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["custom_id"], "req-a");
    assert_eq!(items[1]["custom_id"], "req-b");
    assert_eq!(items[0]["params"]["model"], "claude-haiku-5-5");

    // Invalid input never reaches the server.
    let err = client(&server).create(&[req("x"), req("x")]).await;
    assert!(err.is_err());
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn retrieve_parses_status_and_counts() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/messages/batches/msgbatch_01Ended"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(ENDED, "application/json"))
        .mount(&server)
        .await;
    let b = client(&server).retrieve("msgbatch_01Ended").await.unwrap();
    assert_eq!(b.processing_status, ProcessingStatus::Ended);
    assert_eq!(b.request_counts.succeeded, 2);
    assert_eq!(b.request_counts.errored, 1);
    assert_eq!(b.request_counts.processing, 0);
    assert_eq!(b.ended_at.as_deref(), Some("2026-11-30T10:05:00Z"));
}

#[tokio::test]
async fn results_keyed_by_custom_id() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/messages/batches/msgbatch_01Ended/results"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(RESULTS, "application/x-jsonl"))
        .mount(&server)
        .await;
    let c = client(&server);
    let map = c.results_by_custom_id("msgbatch_01Ended").await.unwrap();
    assert_eq!(map.len(), 4);
    assert!(matches!(map["req-b"], BatchResult::Succeeded { .. }));
    assert!(matches!(map["req-a"], BatchResult::Errored { .. }));
    assert!(matches!(map["req-d"], BatchResult::Unknown(_)));

    let mut s = Box::pin(c.results("msgbatch_01Ended").await.unwrap());
    assert_eq!(s.next().await.unwrap().unwrap().custom_id, "req-c");

    // Duplicate custom_id is a stream error.
    let dup = server_with_body(&format!("{RESULTS}{}", RESULTS.lines().next().unwrap())).await;
    let err = client(&dup)
        .results_by_custom_id("msgbatch_01Ended")
        .await
        .unwrap_err();
    assert!(matches!(err, aos_llm::Error::Stream(_)), "{err:?}");
}

async fn server_with_body(body: &str) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/messages/batches/msgbatch_01Ended/results"))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(body.to_owned(), "application/x-jsonl"),
        )
        .mount(&server)
        .await;
    server
}

fn advisor_req(id: &str) -> BatchRequest {
    let advisor = AdvisorTool::new(&Model::Sonnet55, Model::Opus55).unwrap();
    let params = MessagesRequest::builder(Model::Sonnet55, 64)
        .message(Message {
            role: Role::User,
            content: vec![ContentBlock::text("hi")],
        })
        .tool(advisor)
        .build()
        .unwrap();
    BatchRequest {
        custom_id: id.to_owned(),
        params,
    }
}

#[tokio::test]
async fn create_sends_union_of_required_betas() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages/batches"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(CREATED, "application/json"))
        .mount(&server)
        .await;
    client(&server)
        .create(&[advisor_req("adv-a"), req("plain"), advisor_req("adv-b")])
        .await
        .unwrap();
    let reqs = server.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 1);
    let betas: Vec<&str> = reqs[0]
        .headers
        .get_all("anthropic-beta")
        .iter()
        .map(|v| v.to_str().unwrap())
        .collect();
    assert_eq!(betas, vec![ADVISOR_BETA]);
}

#[tokio::test]
async fn results_by_custom_id_rejects_duplicate() {
    let server = MockServer::start().await;
    let body = concat!(
        r#"{"custom_id":"dup","result":{"type":"canceled"}}"#,
        "\n",
        r#"{"custom_id":"dup","result":{"type":"expired"}}"#,
        "\n",
    );
    Mock::given(method("GET"))
        .and(path("/v1/messages/batches/msgbatch_01Ended/results"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(body, "application/x-jsonl"))
        .mount(&server)
        .await;
    let err = client(&server)
        .results_by_custom_id("msgbatch_01Ended")
        .await
        .unwrap_err();
    assert!(matches!(err, aos_llm::Error::Stream(_)), "{err:?}");
}

#[tokio::test]
async fn invalid_batch_id_sends_nothing() {
    let server = MockServer::start().await;
    let c = client(&server);
    assert!(matches!(
        c.retrieve("../x").await,
        Err(aos_llm::Error::InvalidRequest(_))
    ));
    assert!(matches!(
        c.results("a/b").await,
        Err(aos_llm::Error::InvalidRequest(_))
    ));
    assert!(matches!(
        c.results_by_custom_id("").await,
        Err(aos_llm::Error::InvalidRequest(_))
    ));
    assert_eq!(server.received_requests().await.unwrap().len(), 0);
}

#[tokio::test]
async fn results_path_ignores_results_url_host() {
    // ended.json points results_url at a foreign host; only the mock must be contacted.
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/messages/batches/msgbatch_01Ended"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(ENDED, "application/json"))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/messages/batches/msgbatch_01Ended/results"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(RESULTS, "application/x-jsonl"))
        .mount(&server)
        .await;
    let c = client(&server);
    let b = c.retrieve("msgbatch_01Ended").await.unwrap();
    assert!(b.results_url.unwrap().contains("evil.example.invalid"));
    let map = c.results_by_custom_id("msgbatch_01Ended").await.unwrap();
    assert_eq!(map.len(), 4);
    let reqs = server.received_requests().await.unwrap();
    let last = reqs.last().unwrap();
    assert_eq!(
        last.url.path(),
        "/v1/messages/batches/msgbatch_01Ended/results"
    );
    assert_eq!(
        last.headers.get("x-api-key").unwrap().to_str().unwrap(),
        KEY
    );
}
