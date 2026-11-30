#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use aos_llm::retry::RetryPolicy;
use aos_llm::transport::{ApiKey, ClientConfig, HttpClient};
use aos_llm::{ApiErrorKind, Error};
use futures_util::{Stream, StreamExt};
use serde_json::{Value, json};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

const KEY: &str = "sk-ant-test-SECRETKEY";

fn client(server: &MockServer, max_retries: u32) -> HttpClient {
    client_at(server.uri(), max_retries)
}

fn client_at(base_url: String, max_retries: u32) -> HttpClient {
    let config = ClientConfig {
        base_url,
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

/// Serves one canned response per accepted connection; the last response repeats. Counts
/// every accepted connection. The request is read to the end of its body before the
/// response is written, and the socket is dropped after the write.
fn raw_server(responses: Vec<Vec<u8>>) -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&count);
    std::thread::spawn(move || {
        for (i, sock) in listener.incoming().enumerate() {
            let Ok(mut sock) = sock else { continue };
            seen.fetch_add(1, Ordering::SeqCst);
            let Some(resp) = responses.get(i).or_else(|| responses.last()) else {
                break;
            };
            read_request(&mut sock);
            let _ = sock.write_all(resp);
        }
    });
    (format!("http://{addr}"), count)
}

/// Reads the request headers up to the blank line, then `Content-Length` body bytes.
fn read_request(sock: &mut TcpStream) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    let head_end = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        match sock.read(&mut chunk) {
            Ok(0) | Err(_) => return,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_ascii_lowercase();
    let body_len = head
        .lines()
        .find_map(|l| l.strip_prefix("content-length:"))
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(0);
    while buf.len() < head_end + body_len {
        match sock.read(&mut chunk) {
            Ok(0) | Err(_) => return,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
}

/// A response whose Content-Length promises `declared` body bytes but carries only `body`.
/// The server closes the socket after it, so the client sees a truncated body.
fn truncated_response(status: &str, declared: usize, body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/event-stream\r\nContent-Length: {declared}\r\n\
         Connection: close\r\n\r\n{body}"
    )
    .into_bytes()
}

const SSE_BODY: &str = "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";

async fn collect_ok<S>(stream: S) -> Vec<u8>
where
    S: Stream<Item = Result<bytes::Bytes, Error>>,
{
    let mut stream = Box::pin(stream);
    let mut out = Vec::new();
    while let Some(item) = stream.next().await {
        out.extend_from_slice(&item.unwrap());
    }
    out
}

async fn first_error<S>(stream: S) -> Option<Error>
where
    S: Stream<Item = Result<bytes::Bytes, Error>>,
{
    let mut stream = Box::pin(stream);
    while let Some(item) = stream.next().await {
        if let Err(e) = item {
            return Some(e);
        }
    }
    None
}

fn transport_failure(err: Error) -> reqwest::Error {
    match err {
        Error::Transport(e) => e,
        other => unreachable!("expected Error::Transport, got {other:?}"),
    }
}

#[tokio::test]
async fn body_read_failure_has_no_url() {
    let body = "{\"partial\":";
    let (base, _) = raw_server(vec![truncated_response("200 OK", 100, body)]);
    let e = client_at(base, 0)
        .post_json::<_, Value>("/v1/messages", &json!({}), &[])
        .await
        .unwrap_err();
    let e = transport_failure(e);
    assert!(e.url().is_none(), "post_json: {e}");

    let (base, _) = raw_server(vec![truncated_response("200 OK", 100, body)]);
    let stream = client_at(base, 0)
        .post_stream("/v1/messages", &json!({}), &[])
        .await
        .unwrap();
    let e = transport_failure(first_error(stream).await.expect("stream yields an error"));
    assert!(e.url().is_none(), "post_stream: {e}");

    let (base, _) = raw_server(vec![truncated_response("200 OK", 100, body)]);
    let stream = client_at(base, 0)
        .get_stream("/v1/stream", &[])
        .await
        .unwrap();
    let e = transport_failure(first_error(stream).await.expect("stream yields an error"));
    assert!(e.url().is_none(), "get_stream: {e}");
}

#[tokio::test]
async fn stream_retries_status_error_before_body() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(529)
                .insert_header("retry-after", "0")
                .set_body_json(err_body("overloaded_error")),
        )
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_string(SSE_BODY))
        .mount(&server)
        .await;
    let stream = client(&server, 2)
        .post_stream("/v1/messages", &json!({}), &[])
        .await
        .unwrap();
    assert_eq!(collect_ok(stream).await, SSE_BODY.as_bytes());
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}

#[tokio::test]
async fn stream_not_retried_after_body_started() {
    let (base, connections) = raw_server(vec![truncated_response("200 OK", 100, "event: mes")]);
    let stream = client_at(base, 3)
        .post_stream("/v1/messages", &json!({}), &[])
        .await
        .unwrap();
    // transport_failure panics the test unless the first error is Error::Transport.
    transport_failure(first_error(stream).await.expect("stream yields an error"));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(connections.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn get_stream_sends_betas() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/stream"))
        // Exact raw value: wiremock's header matcher splits on commas and never equals "a-1,b-2".
        .and(|req: &Request| {
            req.headers
                .get("anthropic-beta")
                .and_then(|v| v.to_str().ok())
                == Some("a-1,b-2")
        })
        .respond_with(ResponseTemplate::new(200).set_body_string(SSE_BODY))
        .mount(&server)
        .await;
    let stream = client(&server, 0)
        .get_stream("/v1/stream", &["b-2", "a-1"])
        .await
        .unwrap();
    assert_eq!(collect_ok(stream).await, SSE_BODY.as_bytes());
}

#[tokio::test]
async fn error_body_read_failure_not_retried() {
    let (base, connections) = raw_server(vec![truncated_response(
        "503 Service Unavailable",
        100,
        "{",
    )]);
    let e = client_at(base, 2)
        .post_json::<_, Value>("/v1/messages", &json!({}), &[])
        .await
        .unwrap_err();
    let e = transport_failure(e);
    assert!(e.url().is_none(), "{e}");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(connections.load(Ordering::SeqCst), 1);
}
