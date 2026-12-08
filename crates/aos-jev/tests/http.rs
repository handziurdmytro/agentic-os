#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::time::Duration;

use aos_core::MicroUsd;
use aos_jev::{Error, JevDecider, PATH};
use aos_model::{Decider, DecisionValue, Question, SpendLedger, SpendLimit};
use serde_json::{Value, json};
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const KEY: &str = "sk-jev-secret";

fn decider(server: &MockServer) -> JevDecider {
    JevDecider::new(KEY.to_owned(), &server.uri())
        .unwrap()
        .with_backoff(Duration::from_millis(1))
}

fn yes_no() -> Question {
    Question::yes_no("done", "Is it done?", "", "", vec!["output".into()])
}

fn noul(p: f64, tokens: u64) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "model": "jev-1.14.0",
        "answers": {"done": {"type": "noul", "noul": p}},
        "usage": {"input_tokens": tokens, "output_tokens": 1}
    }))
}

#[tokio::test]
async fn sends_bearer_key_and_settles_cost() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(PATH))
        .and(header("authorization", format!("Bearer {KEY}").as_str()))
        .respond_with(noul(0.9, 1000))
        .expect(1)
        .mount(&server)
        .await;
    let ledger = Arc::new(SpendLedger::new(SpendLimit {
        cap: MicroUsd(1_000_000),
        max_requests_per_minute: 100,
    }));
    let d = decider(&server).with_ledger(ledger.clone());
    let decision = d.decide(&yes_no()).await.unwrap();
    assert_eq!(decision.value, DecisionValue::Yes(true));
    assert!((decision.probability - 0.9).abs() < 1e-9);
    assert_eq!(decision.cost, MicroUsd(42));
    assert_eq!(decision.backend, "jev:jev-1.14.0");
    assert_eq!(ledger.charged(), MicroUsd(42));
    let body: Value =
        serde_json::from_slice(&server.received_requests().await.unwrap()[0].body).unwrap();
    assert_eq!(body["questions"]["done"]["type"], "noul");
}

#[tokio::test]
async fn many_concurrent_questions_ignore_the_anthropic_rate_limit() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(noul(0.9, 1000))
        .mount(&server)
        .await;
    let ledger = Arc::new(SpendLedger::new(SpendLimit {
        cap: MicroUsd(1_000_000),
        max_requests_per_minute: 2,
    }));
    let d = Arc::new(decider(&server).with_ledger(ledger.clone()));
    let mut tasks = Vec::new();
    for _ in 0..12 {
        let d = d.clone();
        tasks.push(tokio::spawn(async move { d.decide(&yes_no()).await }));
    }
    for t in tasks {
        assert_eq!(t.await.unwrap().unwrap().value, DecisionValue::Yes(true));
    }
    assert_eq!(ledger.charged(), MicroUsd(12 * 42));
    assert!(ledger.reserve(MicroUsd(1)).is_ok());
    assert!(ledger.reserve(MicroUsd(1)).is_ok());
    assert!(ledger.reserve(MicroUsd(1)).is_err());
}

#[tokio::test]
async fn busy_is_retried_once() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(529))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(noul(0.1, 1))
        .mount(&server)
        .await;
    let decision = decider(&server).ask(&yes_no()).await.unwrap();
    assert_eq!(decision.value, DecisionValue::Yes(false));
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}

#[tokio::test]
async fn busy_twice_is_busy() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(429))
        .expect(2)
        .mount(&server)
        .await;
    assert!(matches!(
        decider(&server).ask(&yes_no()).await,
        Err(Error::Busy(_))
    ));
}

#[tokio::test]
async fn timeout_is_retried_then_busy() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(noul(0.5, 1).set_delay(Duration::from_millis(300)))
        .expect(2)
        .mount(&server)
        .await;
    let d = decider(&server)
        .with_timeout(Duration::from_millis(50))
        .unwrap();
    assert!(matches!(d.ask(&yes_no()).await, Err(Error::Busy(_))));
}

#[tokio::test]
async fn validation_error_is_request_and_key_is_redacted() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(422).set_body_string(format!("bad key {KEY}")))
        .expect(1)
        .mount(&server)
        .await;
    let err = decider(&server).ask(&yes_no()).await.unwrap_err();
    assert!(matches!(err, Error::Request { status: 422, .. }));
    assert!(!err.to_string().contains(KEY));
    assert!(err.to_string().contains("<redacted>"));
}

#[tokio::test]
async fn missing_answer_and_oversized_body_are_unusable() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"answers": {}})))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_string("x".repeat((1 << 20) + 10)))
        .mount(&server)
        .await;
    let d = decider(&server);
    assert!(matches!(d.ask(&yes_no()).await, Err(Error::Unusable(_))));
    assert!(matches!(d.ask(&yes_no()).await, Err(Error::Unusable(_))));
}

#[tokio::test]
async fn invalid_question_sends_nothing() {
    let server = MockServer::start().await;
    let mut q = yes_no();
    q.name.clear();
    assert!(matches!(
        decider(&server).ask(&q).await,
        Err(Error::Question(_))
    ));
    assert!(server.received_requests().await.unwrap().is_empty());
}
