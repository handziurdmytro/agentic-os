#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use aos_cli::context::ProviderCounter;
use aos_context::TokenCounter;
use aos_core::MicroUsd;
use aos_llm::retry::RetryPolicy;
use aos_llm::{AnthropicProvider, ApiKey, ClientConfig};
use aos_model::{SpendLedger, SpendLimit};
use serde_json::Value;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

struct Counting {
    calls: Arc<AtomicUsize>,
    texts: Arc<std::sync::Mutex<Vec<String>>>,
}

impl Respond for Counting {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let body: Value = serde_json::from_slice(&request.body).unwrap();
        assert!(body.get("max_tokens").is_none(), "{body}");
        let content = &body["messages"][0]["content"];
        let text = content
            .as_str()
            .map(str::to_owned)
            .or_else(|| content[0]["text"].as_str().map(str::to_owned))
            .unwrap();
        self.texts.lock().unwrap().push(text.clone());
        let tokens = 8 + text.split_whitespace().count() as u64 * 3;
        ResponseTemplate::new(200).set_body_raw(
            format!("{{\"input_tokens\": {tokens}}}"),
            "application/json",
        )
    }
}

async fn provider(server: &MockServer, retries: u32) -> Arc<AnthropicProvider> {
    let ledger = Arc::new(SpendLedger::new(SpendLimit {
        cap: MicroUsd(1_000_000),
        max_requests_per_minute: 1_000,
    }));
    let config = ClientConfig {
        base_url: server.uri(),
        timeout: Duration::from_secs(5),
        retry: RetryPolicy {
            max_retries: retries,
            base_delay: Duration::from_millis(1),
            max_delay: Duration::from_millis(5),
            max_retry_after: Duration::from_secs(60),
        },
    };
    let key = ApiKey::from_lookup(|_| Some("sk-test".to_owned())).unwrap();
    Arc::new(AnthropicProvider::new(config, key, ledger).unwrap())
}

#[tokio::test]
async fn counter_subtracts_a_cached_per_model_baseline() {
    let server = MockServer::start().await;
    let calls = Arc::new(AtomicUsize::new(0));
    let texts = Arc::new(std::sync::Mutex::new(Vec::new()));
    Mock::given(method("POST"))
        .and(path("/v1/messages/count_tokens"))
        .respond_with(Counting {
            calls: calls.clone(),
            texts: texts.clone(),
        })
        .mount(&server)
        .await;
    let counter = ProviderCounter::new(provider(&server, 0).await);
    let model = "claude-haiku-5-5";
    assert_eq!(counter.count(model, "two words").await.unwrap(), 3);
    assert_eq!(counter.count(model, "now three words").await.unwrap(), 6);
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    assert_eq!(
        *texts.lock().unwrap(),
        [
            aos_cli::context::BASELINE_TEXT,
            "two words",
            "now three words"
        ]
    );
    assert_eq!(
        counter.count("claude-opus-5-5", "two words").await.unwrap(),
        3
    );
    assert_eq!(calls.load(Ordering::SeqCst), 5);
}

#[tokio::test]
async fn counter_honours_the_client_retry_policy_and_reports_errors() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages/count_tokens"))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("retry-after", "0")
                .set_body_raw(
                    "{\"type\":\"error\",\"error\":{\"type\":\"rate_limit_error\",\"message\":\"slow down\"}}",
                    "application/json",
                ),
        )
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/messages/count_tokens"))
        .respond_with(Counting {
            calls: Arc::new(AtomicUsize::new(0)),
            texts: Arc::new(std::sync::Mutex::new(Vec::new())),
        })
        .with_priority(2)
        .mount(&server)
        .await;
    let counter = ProviderCounter::new(provider(&server, 2).await);
    assert_eq!(
        counter
            .count("claude-haiku-5-5", "two words")
            .await
            .unwrap(),
        3
    );

    let failing = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages/count_tokens"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&failing)
        .await;
    let counter = ProviderCounter::new(provider(&failing, 0).await);
    let err = counter
        .count("claude-haiku-5-5", "two words")
        .await
        .unwrap_err();
    assert!(matches!(err, aos_context::Error::Count(_)), "{err}");
}
