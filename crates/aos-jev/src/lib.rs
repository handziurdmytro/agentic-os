#![forbid(unsafe_code)]

mod wire;

use std::sync::Arc;
use std::time::Duration;

use aos_core::{BoxFuture, MicroUsd};
use aos_model::{Decider, Decision, Question, SpendError, SpendLedger};

pub const API_KEY_ENV: &str = "JEV_API_KEY";
pub const BASE_URL_ENV: &str = "JEV_BASE_URL";
pub const DEFAULT_BASE_URL: &str = "https://api.typesafe.ai";
pub const PATH: &str = "/v1/systemone";
pub const MODEL: &str = "jev-1.14.0";
pub const MAX_RESPONSE_BYTES: usize = 1 << 20;
pub const REVERSED_SUFFIX: &str = "__reversed";
const ERROR_BODY_BYTES: usize = 300;
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_BACKOFF: Duration = Duration::from_millis(200);

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("JEV_API_KEY is not set")]
    MissingKey,
    #[error("invalid Jev base url: {0}")]
    BadBaseUrl(String),
    #[error("invalid question: {0}")]
    Question(String),
    #[error("Jev is busy: {0}")]
    Busy(String),
    #[error("Jev rejected the request (status {status}): {body}")]
    Request { status: u16, body: String },
    #[error("unusable Jev answer: {0}")]
    Unusable(String),
    #[error("Jev call failed: {0}")]
    Http(String),
    #[error(transparent)]
    Spend(#[from] SpendError),
}

pub type Result<T> = std::result::Result<T, Error>;

impl From<Error> for aos_model::Error {
    fn from(e: Error) -> Self {
        match e {
            Error::Busy(m) => aos_model::Error::Busy(m),
            Error::Unusable(m) => aos_model::Error::Unusable(m),
            Error::Question(m) => aos_model::Error::InvalidRequest(m),
            Error::Spend(s) => aos_model::Error::Spend(s),
            other => aos_model::Error::Provider {
                retryable: false,
                message: other.to_string(),
            },
        }
    }
}

#[derive(Clone)]
struct Key(String);

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<redacted>")
    }
}

pub fn cost_of(input_tokens: u64) -> MicroUsd {
    let milli = u128::from(input_tokens) * 42;
    let micro = milli.div_ceil(1000);
    MicroUsd(u64::try_from(micro).unwrap_or(u64::MAX))
}

pub struct JevDecider {
    http: reqwest::Client,
    url: String,
    key: Key,
    ledger: Option<Arc<SpendLedger>>,
    backoff: Duration,
    name: String,
}

impl std::fmt::Debug for JevDecider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JevDecider")
            .field("url", &self.url)
            .field("key", &self.key)
            .field("backoff", &self.backoff)
            .finish_non_exhaustive()
    }
}

enum Posted {
    Body(Vec<u8>),
    Retry(String),
}

impl JevDecider {
    pub fn from_env() -> Result<Self> {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self> {
        let key = lookup(API_KEY_ENV)
            .filter(|k| !k.trim().is_empty())
            .ok_or(Error::MissingKey)?;
        let base = lookup(BASE_URL_ENV)
            .filter(|b| !b.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_BASE_URL.to_owned());
        Self::new(key, &base)
    }

    pub fn new(key: String, base_url: &str) -> Result<Self> {
        if key.trim().is_empty() {
            return Err(Error::MissingKey);
        }
        let base = base_url.trim().trim_end_matches('/');
        if !(base.starts_with("https://") || base.starts_with("http://")) {
            return Err(Error::BadBaseUrl(base.to_owned()));
        }
        let http = reqwest::Client::builder()
            .timeout(DEFAULT_TIMEOUT)
            .build()
            .map_err(|e| Error::Http(e.without_url().to_string()))?;
        Ok(Self {
            http,
            url: format!("{base}{PATH}"),
            key: Key(key),
            ledger: None,
            backoff: DEFAULT_BACKOFF,
            name: format!("jev:{MODEL}"),
        })
    }

    #[must_use]
    pub fn with_ledger(mut self, ledger: Arc<SpendLedger>) -> Self {
        self.ledger = Some(ledger);
        self
    }

    #[must_use]
    pub fn with_backoff(mut self, backoff: Duration) -> Self {
        self.backoff = backoff;
        self
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Result<Self> {
        self.http = reqwest::Client::builder()
            .timeout(timeout)
            .build()
            .map_err(|e| Error::Http(e.without_url().to_string()))?;
        Ok(self)
    }

    pub async fn ask(&self, q: &Question) -> Result<Decision> {
        q.validate().map_err(|e| Error::Question(e.to_string()))?;
        let body = wire::encode(q)?;
        let reservation = match &self.ledger {
            Some(l) => Some(l.reserve_unmetered(cost_of(body.len() as u64))?),
            None => None,
        };
        let mut posted = self.post(&body).await?;
        if let Posted::Retry(_) = posted {
            tokio::time::sleep(self.backoff).await;
            posted = self.post(&body).await?;
        }
        let data = match posted {
            Posted::Body(data) => data,
            Posted::Retry(why) => return Err(Error::Busy(why)),
        };
        let (mut decision, tokens) = wire::decode(q, &data)?;
        decision.cost = cost_of(tokens);
        decision.backend = self.name.clone();
        if let Some(r) = reservation {
            r.settle(decision.cost);
        }
        Ok(decision)
    }

    fn redact(&self, text: &str) -> String {
        text.replace(&self.key.0, "<redacted>")
    }

    async fn post(&self, body: &[u8]) -> Result<Posted> {
        let sent = self
            .http
            .post(&self.url)
            .header("content-type", "application/json")
            .bearer_auth(&self.key.0)
            .body(body.to_vec())
            .send()
            .await;
        let mut resp = match sent {
            Ok(r) => r,
            Err(e) if e.is_timeout() => return Ok(Posted::Retry("timed out".to_owned())),
            Err(e) => return Err(Error::Http(self.redact(&e.without_url().to_string()))),
        };
        let status = resp.status().as_u16();
        let mut data = Vec::new();
        let mut over = false;
        loop {
            match resp.chunk().await {
                Ok(Some(chunk)) => {
                    let room = MAX_RESPONSE_BYTES.saturating_sub(data.len());
                    if chunk.len() > room {
                        data.extend_from_slice(&chunk[..room]);
                        over = true;
                        break;
                    }
                    data.extend_from_slice(&chunk);
                }
                Ok(None) => break,
                Err(e) if e.is_timeout() => return Ok(Posted::Retry("timed out".to_owned())),
                Err(e) => return Err(Error::Http(self.redact(&e.without_url().to_string()))),
            }
        }
        match status {
            200 if over => Err(Error::Unusable(format!(
                "response exceeds {MAX_RESPONSE_BYTES} bytes"
            ))),
            200 => Ok(Posted::Body(data)),
            429 | 503 | 529 => Ok(Posted::Retry(format!("status {status}"))),
            400 | 413 | 422 => Err(Error::Request {
                status,
                body: self.redact(&truncate(&String::from_utf8_lossy(&data), ERROR_BODY_BYTES)),
            }),
            _ => Err(Error::Http(format!(
                "status {status}: {}",
                self.redact(&truncate(&String::from_utf8_lossy(&data), ERROR_BODY_BYTES))
            ))),
        }
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_owned();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_owned()
}

impl Decider for JevDecider {
    fn decide<'a>(&'a self, q: &'a Question) -> BoxFuture<'a, aos_model::Result<Decision>> {
        Box::pin(async move { self.ask(q).await.map_err(aos_model::Error::from) })
    }

    fn name(&self) -> &str {
        &self.name
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cost_rounds_up_to_whole_micro_usd() {
        assert_eq!(cost_of(0), MicroUsd(0));
        assert_eq!(cost_of(1), MicroUsd(1));
        assert_eq!(cost_of(1000), MicroUsd(42));
        assert_eq!(cost_of(1001), MicroUsd(43));
        assert_eq!(cost_of(1_000_000), MicroUsd(42_000));
    }

    #[test]
    fn key_only_from_jev_api_key_and_never_in_debug() {
        let d = JevDecider::from_lookup(|k| match k {
            API_KEY_ENV => Some("sk-secret-123".to_owned()),
            _ => None,
        })
        .unwrap();
        assert_eq!(d.url, "https://api.typesafe.ai/v1/systemone");
        assert!(!format!("{d:?}").contains("sk-secret-123"));
        assert!(matches!(
            JevDecider::from_lookup(|k| (k == "ANTHROPIC_API_KEY").then(|| "x".to_owned())),
            Err(Error::MissingKey)
        ));
        assert!(matches!(
            JevDecider::from_lookup(|_| Some(" ".to_owned())),
            Err(Error::MissingKey)
        ));
    }

    #[test]
    fn truncate_keeps_char_boundary() {
        assert_eq!(truncate("abc", 5), "abc");
        assert_eq!(truncate("aé", 2), "a");
    }
}
