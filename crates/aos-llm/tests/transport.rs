#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use aos_llm::retry::RetryPolicy;
use aos_llm::transport::{ApiKey, ClientConfig, HttpClient};
use aos_llm::{ApiErrorKind, Error};
use serde_json::{Value, json};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const KEY: &str = "sk-ant-test-SECRETKEY";

fn client(server: &MockServer, max_retries: u32) -> HttpClient {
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
    let key = ApiKey::from_lookup(|_| Some(KEY.to_owned())).unwrap();
    HttpClient::new(config, key).unwrap()
}

fn err_body(ty: &str) -> Value {
    json!({"type":"error","error":{"type":ty,"message":"nope"},"request_id":"req_1"})
}

fn ok() -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({"ok": true}))
}

#[tokio::test]
async fn sends_key_version_and_content_type_headers() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ok())
        .mount(&server)
        .await;
    let v: Value = client(&server, 0)
        .post_json("/v1/messages", &json!({"a": 1}), &[])
        .await
        .unwrap();
    assert_eq!(v["ok"], true);
    let reqs = server.received_requests().await.unwrap();
    let h = &reqs[0].headers;
    assert_eq!(h.get("x-api-key").unwrap().to_str().unwrap(), KEY);
    assert_eq!(
        h.get("anthropic-version").unwrap().to_str().unwrap(),
        "2026-10-21"
    );
    assert_eq!(
        h.get("content-type").unwrap().to_str().unwrap(),
        "application/json"
    );
    assert!(h.get("anthropic-beta").is_none());
}

#[tokio::test]
async fn beta_header_sorted_deduplicated() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ok())
        .mount(&server)
        .await;
    let _: Value = client(&server, 0)
        .get_json("/v1/models", &["b-2", "a-1", "b-2"])
        .await
        .unwrap();
    let reqs = server.received_requests().await.unwrap();
    let betas: Vec<_> = reqs[0].headers.get_all("anthropic-beta").iter().collect();
    assert_eq!(betas.len(), 1);
    assert_eq!(betas[0].to_str().unwrap(), "a-1,b-2");
}

#[tokio::test]
async fn retries_429_then_succeeds() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("retry-after", "0")
                .set_body_json(err_body("rate_limit_error")),
        )
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(ok())
        .mount(&server)
        .await;
    let v: Value = client(&server, 2)
        .post_json("/v1/messages", &json!({}), &[])
        .await
        .unwrap();
    assert_eq!(v["ok"], true);
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}

#[tokio::test]
async fn retries_529_overloaded() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(529)
                .insert_header("retry-after", "0")
                .set_body_json(err_body("overloaded_error")),
        )
        .up_to_n_times(2)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(ok())
        .mount(&server)
        .await;
    let v: Value = client(&server, 2)
        .post_json("/v1/messages", &json!({}), &[])
        .await
        .unwrap();
    assert_eq!(v["ok"], true);
    assert_eq!(server.received_requests().await.unwrap().len(), 3);
}

#[tokio::test]
async fn does_not_retry_400() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(400).set_body_json(err_body("invalid_request_error")))
        .mount(&server)
        .await;
    let e = client(&server, 3)
        .post_json::<_, Value>("/v1/messages", &json!({}), &[])
        .await
        .unwrap_err();
    let Error::Api(api) = e else {
        panic!("not an api error")
    };
    assert_eq!(api.kind, ApiErrorKind::InvalidRequest);
    assert_eq!(api.status, Some(400));
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn auth_401_typed_not_retried() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(401).set_body_json(err_body("authentication_error")))
        .mount(&server)
        .await;
    let e = client(&server, 3)
        .post_json::<_, Value>("/v1/messages", &json!({}), &[])
        .await
        .unwrap_err();
    let Error::Api(api) = e else {
        panic!("not an api error")
    };
    assert_eq!(api.kind, ApiErrorKind::Authentication);
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn exhausted_retries_return_last_error() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(529)
                .insert_header("retry-after", "0")
                .set_body_json(err_body("overloaded_error")),
        )
        .mount(&server)
        .await;
    let e = client(&server, 2)
        .post_json::<_, Value>("/v1/messages", &json!({}), &[])
        .await
        .unwrap_err();
    let Error::Api(api) = e else {
        panic!("not an api error")
    };
    assert_eq!(api.kind, ApiErrorKind::Overloaded);
    assert_eq!(api.status, Some(529));
    assert_eq!(server.received_requests().await.unwrap().len(), 3);
}

#[tokio::test]
async fn should_retry_false_stops() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(529)
                .insert_header("x-should-retry", "false")
                .set_body_json(err_body("overloaded_error")),
        )
        .mount(&server)
        .await;
    let e = client(&server, 3)
        .post_json::<_, Value>("/v1/messages", &json!({}), &[])
        .await
        .unwrap_err();
    assert!(matches!(e, Error::Api(_)));
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn error_display_never_contains_key() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(401).set_body_json(err_body("authentication_error")))
        .mount(&server)
        .await;
    let c = client(&server, 0);
    let e = c
        .post_json::<_, Value>("/v1/messages", &json!({}), &[])
        .await
        .unwrap_err();
    assert!(!e.to_string().contains("SECRETKEY"));
    assert!(!format!("{e:?}").contains("SECRETKEY"));
    assert!(!format!("{c:?}").contains("SECRETKEY"));

    // Transport failure: nothing listens on the discarded server's address.
    let addr = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let c = HttpClient::new(
        ClientConfig {
            base_url: format!("http://{addr}"),
            timeout: Duration::from_secs(5),
            retry: RetryPolicy {
                max_retries: 0,
                ..RetryPolicy::default()
            },
        },
        ApiKey::from_lookup(|_| Some(KEY.to_owned())).unwrap(),
    )
    .unwrap();
    let e = c
        .post_json::<_, Value>("/v1/messages", &json!({}), &[])
        .await
        .unwrap_err();
    assert!(matches!(e, Error::Transport(_)), "{e:?}");
    assert!(!e.to_string().contains("SECRETKEY"));
    assert!(!format!("{e:?}").contains("SECRETKEY"));
}
