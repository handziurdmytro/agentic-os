use std::sync::Mutex;
use std::time::Duration;

use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use reqwest::Method;
use reqwest::header::{CONTENT_TYPE, HeaderName, HeaderValue};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::api_error::{ResponseMeta, api_error};
use crate::retry::RetryPolicy;
use crate::{Error, Result};

/// On this version sampling parameters are rejected. (unchecked)
pub const ANTHROPIC_VERSION: &str = "2026-10-21";
/// The only environment variable the key is read from. (test: src/transport.rs::tests::api_key_only_from_anthropic_api_key)
pub const API_KEY_ENV: &str = "ANTHROPIC_API_KEY";

/// The only holder of the `ANTHROPIC_API_KEY` value (kb/invariants I1). Invariant: non-empty;
/// never serialized, cloned or displayed; `Debug` is `ApiKey(<redacted>)`; built only from
/// [`API_KEY_ENV`]. (test: src/transport.rs::tests::api_key_debug_is_redacted, src/transport.rs::tests::api_key_only_from_anthropic_api_key, src/transport.rs::tests::empty_or_missing_key_is_error)
pub struct ApiKey(String);

impl ApiKey {
    pub fn from_env() -> Result<ApiKey> {
        ApiKey::from_lookup(|name| std::env::var(name).ok())
    }

    /// Calls `f` with exactly [`API_KEY_ENV`]. An empty or missing value is
    /// [`Error::MissingApiKey`]. (test: src/transport.rs::tests::api_key_only_from_anthropic_api_key, src/transport.rs::tests::empty_or_missing_key_is_error)
    pub fn from_lookup(f: impl FnOnce(&str) -> Option<String>) -> Result<ApiKey> {
        match f(API_KEY_ENV) {
            Some(v) if !v.trim().is_empty() => Ok(ApiKey(v)),
            _ => Err(Error::MissingApiKey),
        }
    }
}

impl std::fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ApiKey(<redacted>)")
    }
}

/// Invariant: holds no secret, so `Debug` is safe. (test: src/transport.rs::tests::client_debug_has_no_key)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientConfig {
    /// Scheme and host (and optional port); the key is sent only here. (unchecked)
    pub base_url: String,
    /// Whole-request timeout. (unchecked)
    pub timeout: Duration,
    pub retry: RetryPolicy,
}

impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            base_url: "https://api.anthropic.com".to_owned(),
            timeout: Duration::from_secs(600),
            retry: RetryPolicy::default(),
        }
    }
}

/// Invariant: the key lives only in a sensitive `HeaderValue` attached per request to `base_url`;
/// it is absent from `Debug` (test: src/transport.rs::tests::client_debug_has_no_key) and from tracing (unchecked).
///
/// The request methods are crate-private so that every network path goes through a client
/// that validates and reserves spend; a bare `HttpClient` cannot send anything by itself.
/// Pinned by the doctest below.
///
/// ```compile_fail,E0624
/// async fn raw(c: aos_llm::transport::HttpClient) {
///     let _: Result<serde_json::Value, _> =
///         c.post_json("/v1/x", &serde_json::json!({}), &[]).await;
/// }
/// ```
pub struct HttpClient {
    client: reqwest::Client,
    base_url: String,
    key: HeaderValue,
    retry: RetryPolicy,
    rng: Mutex<fastrand::Rng>,
}

impl std::fmt::Debug for HttpClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpClient")
            .field("base_url", &self.base_url)
            .field("retry", &self.retry)
            .finish_non_exhaustive()
    }
}

impl HttpClient {
    pub fn new(config: ClientConfig, key: ApiKey) -> Result<Self> {
        let mut value = HeaderValue::from_str(&key.0)
            .map_err(|_| Error::InvalidRequest("API key is not a valid header value".into()))?;
        value.set_sensitive(true);
        let client = reqwest::Client::builder()
            .timeout(config.timeout)
            .build()
            .map_err(transport_err)?;
        Ok(Self {
            client,
            base_url: config.base_url.trim_end_matches('/').to_owned(),
            key: value,
            retry: config.retry,
            rng: Mutex::new(fastrand::Rng::new()),
        })
    }

    /// Contract: every occurrence of the exact key value becomes `<api-key>`; only a whole-value
    /// match is replaced, so text holding just part of the key is returned unchanged.
    /// (test: src/transport.rs::tests::redact_key_replaces_exact_value)
    pub fn redact_key(&self, text: &str) -> String {
        match self.key.to_str() {
            Ok(key) if !key.is_empty() => text.replace(key, "<api-key>"),
            _ => text.to_owned(),
        }
    }

    pub(crate) async fn post_json<B: Serialize, T: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
        betas: &[&str],
    ) -> Result<T> {
        let resp = self
            .send(Method::POST, path, Some(encode(body)?), betas)
            .await?;
        decode_response(resp).await
    }

    pub(crate) async fn get_json<T: DeserializeOwned>(
        &self,
        path: &str,
        betas: &[&str],
    ) -> Result<T> {
        let resp = self.send(Method::GET, path, None, betas).await?;
        decode_response(resp).await
    }

    /// Retries happen only until the status is received; body errors surface in the stream and
    /// are never retried. (test: src/transport_tests.rs::stream_not_retried_after_body_started, src/transport_tests.rs::stream_retries_status_error_before_body)
    pub(crate) async fn post_stream<B: Serialize>(
        &self,
        path: &str,
        body: &B,
        betas: &[&str],
    ) -> Result<impl Stream<Item = Result<Bytes>> + use<B>> {
        let resp = self
            .send(Method::POST, path, Some(encode(body)?), betas)
            .await?;
        Ok(resp.bytes_stream().map(|r| r.map_err(transport_err)))
    }

    pub(crate) async fn get_stream(
        &self,
        path: &str,
        betas: &[&str],
    ) -> Result<impl Stream<Item = Result<Bytes>> + use<>> {
        let resp = self.send(Method::GET, path, None, betas).await?;
        Ok(resp.bytes_stream().map(|r| r.map_err(transport_err)))
    }

    /// Returns only a 2xx response. A failed error-body read is retried only if it is a timeout or
    /// connect failure (`Error::is_retryable`); a truncated body is not retried.
    /// (test: src/transport_tests.rs::error_body_read_failure_not_retried)
    async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<Vec<u8>>,
        betas: &[&str],
    ) -> Result<reqwest::Response> {
        let url = format!("{}{}", self.base_url, path);
        let beta = beta_header(betas);
        let mut attempt: u32 = 0;
        loop {
            let mut req = self
                .client
                .request(method.clone(), &url)
                .header(HeaderName::from_static("x-api-key"), self.key.clone())
                .header("anthropic-version", ANTHROPIC_VERSION);
            if let Some(b) = &beta {
                req = req.header("anthropic-beta", b.as_str());
            }
            if let Some(b) = &body {
                req = req.header(CONTENT_TYPE, "application/json").body(b.clone());
            }
            let err = match req.send().await {
                Ok(resp) if resp.status().is_success() => {
                    tracing::debug!(%method, path, status = resp.status().as_u16(), attempt, "response");
                    return Ok(resp);
                }
                Ok(resp) => {
                    let status = resp.status().as_u16();
                    let meta = ResponseMeta::from_headers(resp.headers());
                    let request_id = meta.request_id.clone();
                    tracing::debug!(%method, path, status, attempt, request_id = ?request_id, "error response");
                    match resp.bytes().await {
                        Ok(bytes) => api_error(Some(status), &bytes, meta),
                        Err(e) => transport_err(e),
                    }
                }
                Err(e) => {
                    tracing::debug!(%method, path, attempt, "transport failure");
                    transport_err(e)
                }
            };
            let delay = {
                let mut rng = self
                    .rng
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                self.retry.next_delay(attempt, &err, &mut rng)
            };
            match delay {
                Some(d) => {
                    tokio::time::sleep(d).await;
                    attempt += 1;
                }
                None => return Err(err),
            }
        }
    }
}

fn encode<B: Serialize>(body: &B) -> Result<Vec<u8>> {
    serde_json::to_vec(body)
        .map_err(|_| Error::InvalidRequest("request body is not serializable".into()))
}

/// Every reqwest error that reaches [`Error`] from this module goes through here with its URL
/// removed, so error text never carries the request path.
/// (test: src/transport_tests.rs::body_read_failure_has_no_url)
fn transport_err(e: reqwest::Error) -> Error {
    Error::Transport(e.without_url())
}

async fn decode_response<T: DeserializeOwned>(resp: reqwest::Response) -> Result<T> {
    let bytes = resp.bytes().await.map_err(transport_err)?;
    serde_json::from_slice(&bytes).map_err(|e| Error::decode("response body", &e))
}

/// Sorted, deduplicated, comma-joined; None when empty. (test: src/transport.rs::tests::beta_header_normalizes)
fn beta_header(betas: &[&str]) -> Option<String> {
    let mut v: Vec<&str> = betas.iter().copied().filter(|b| !b.is_empty()).collect();
    v.sort_unstable();
    v.dedup();
    (!v.is_empty()).then(|| v.join(","))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_key_debug_is_redacted() {
        let key = ApiKey::from_lookup(|_| Some("sk-ant-SECRET".into())).unwrap();
        assert_eq!(format!("{key:?}"), "ApiKey(<redacted>)");
        assert_eq!(format!("{key:#?}"), "ApiKey(<redacted>)");
    }

    #[test]
    fn api_key_only_from_anthropic_api_key() {
        let mut asked = Vec::new();
        let key = ApiKey::from_lookup(|name| {
            asked.push(name.to_owned());
            (name == "ANTHROPIC_API_KEY").then(|| "k".to_owned())
        });
        assert!(key.is_ok());
        assert_eq!(asked, vec!["ANTHROPIC_API_KEY".to_owned()]);
        assert_eq!(API_KEY_ENV, "ANTHROPIC_API_KEY");
    }

    #[test]
    fn empty_or_missing_key_is_error() {
        assert!(matches!(
            ApiKey::from_lookup(|_| None),
            Err(Error::MissingApiKey)
        ));
        assert!(matches!(
            ApiKey::from_lookup(|_| Some(String::new())),
            Err(Error::MissingApiKey)
        ));
    }

    #[test]
    fn client_debug_has_no_key() {
        let key = ApiKey::from_lookup(|_| Some("sk-ant-SECRET".into())).unwrap();
        let client = HttpClient::new(ClientConfig::default(), key).unwrap();
        let s = format!("{client:?} {:?}", ClientConfig::default());
        assert!(!s.contains("SECRET"), "{s}");
    }

    #[test]
    fn redact_key_replaces_exact_value() {
        let key = ApiKey::from_lookup(|_| Some("plainkey-123ABC".into())).unwrap();
        let client = HttpClient::new(ClientConfig::default(), key).unwrap();
        let text = r#"{"a":"plainkey-123ABC","b":"x plainkey-123ABC y"}"#;
        let out = client.redact_key(text);
        assert!(!out.contains("plainkey-123ABC"), "{out}");
        assert_eq!(out.matches("<api-key>").count(), 2, "{out}");
        let partial = r#"{"a":"plainkey-123"}"#;
        assert_eq!(client.redact_key(partial), partial);
    }

    #[test]
    fn client_config_serde_round_trip() {
        let cfg = ClientConfig {
            base_url: "http://127.0.0.1:1".into(),
            timeout: Duration::from_millis(1500),
            retry: RetryPolicy::default(),
        };
        let json = serde_json::to_string(&cfg).unwrap();
        let back: ClientConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(back, cfg);
    }

    #[test]
    fn beta_header_normalizes() {
        assert_eq!(beta_header(&[]), None);
        assert_eq!(beta_header(&["b", "a", "b"]).as_deref(), Some("a,b"));
    }
}

#[cfg(test)]
#[path = "transport_tests.rs"]
mod http_tests;
