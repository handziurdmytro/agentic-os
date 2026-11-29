//! Parsing API error bodies and headers into `ApiError`.

use std::time::Duration;

use reqwest::header::HeaderMap;
use serde::{Deserialize, Serialize};

use crate::{ApiError, ApiErrorKind, Error};

/// Upper bound on the body bytes kept as the message of a non-structured error.
const MAX_FALLBACK_MESSAGE_BYTES: usize = 512;

/// Response metadata taken from headers. Invariant: `retry_after` is never negative or
/// non-finite; it is None for an HTTP-date or a missing or unparseable header.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResponseMeta {
    pub request_id: Option<String>,
    pub retry_after: Option<Duration>,
    /// The `x-should-retry` header; when Some, it overrides the status-based retry rule.
    pub should_retry: Option<bool>,
}

impl ResponseMeta {
    /// Reads `request-id`, `retry-after-ms` (preferred), `retry-after` (seconds) and
    /// `x-should-retry`. A value that does not parse is ignored, never an error.
    pub fn from_headers(headers: &HeaderMap) -> Self {
        Self {
            request_id: header_str(headers, "request-id").map(str::to_owned),
            retry_after: header_secs(headers, "retry-after-ms", 1000.0)
                .or_else(|| header_secs(headers, "retry-after", 1.0)),
            should_retry: header_str(headers, "x-should-retry").and_then(|v| match v.trim() {
                "true" => Some(true),
                "false" => Some(false),
                _ => None,
            }),
        }
    }
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name)?.to_str().ok()
}

/// Parses a numeric header and divides it by `divisor` to get seconds.
fn header_secs(headers: &HeaderMap, name: &str, divisor: f64) -> Option<Duration> {
    let value: f64 = header_str(headers, name)?.trim().parse().ok()?;
    Duration::try_from_secs_f64(value / divisor).ok()
}

/// Builds `Error::Api` from an HTTP error response or an SSE `error` event (`status` None).
/// A body shaped `{"error":{"type":str,"message":str}}` is used as is; any other body gives a
/// kind derived from `status` and the body itself (lossy UTF-8, at most 512 bytes) as message.
pub fn api_error(status: Option<u16>, body: &[u8], meta: ResponseMeta) -> Error {
    let (kind, message) = match parse_structured(body) {
        Some(parsed) => parsed,
        None => (kind_from_status(status), fallback_message(body)),
    };
    Error::Api(ApiError {
        status,
        kind,
        message,
        request_id: meta.request_id,
        retry_after: meta.retry_after,
        should_retry: meta.should_retry,
    })
}

fn parse_structured(body: &[u8]) -> Option<(ApiErrorKind, String)> {
    let value: serde_json::Value = serde_json::from_slice(body).ok()?;
    let error = value.get("error")?;
    let kind = ApiErrorKind::from_type(error.get("type")?.as_str()?);
    let message = error.get("message")?.as_str()?.to_owned();
    Some((kind, message))
}

fn kind_from_status(status: Option<u16>) -> ApiErrorKind {
    match status {
        Some(400) => ApiErrorKind::InvalidRequest,
        Some(401) => ApiErrorKind::Authentication,
        Some(403) => ApiErrorKind::Permission,
        Some(404) => ApiErrorKind::NotFound,
        Some(413) => ApiErrorKind::RequestTooLarge,
        Some(429) => ApiErrorKind::RateLimit,
        Some(529) => ApiErrorKind::Overloaded,
        Some(s) if (500..600).contains(&s) => ApiErrorKind::Api,
        Some(s) => ApiErrorKind::Other(format!("http_{s}")),
        None => ApiErrorKind::Other("unknown".to_owned()),
    }
}

fn fallback_message(body: &[u8]) -> String {
    let head = &body[..body.len().min(MAX_FALLBACK_MESSAGE_BYTES)];
    String::from_utf8_lossy(head).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::{HeaderMap, HeaderValue};

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (k, v) in pairs {
            map.insert(*k, HeaderValue::from_static(v));
        }
        map
    }

    fn api_of(err: Error) -> ApiError {
        match err {
            Error::Api(e) => e,
            other => panic!("expected Error::Api, got {other:?}"),
        }
    }

    #[test]
    fn parses_error_body_type_and_message() {
        let body = br#"{"type":"error","error":{"type":"rate_limit_error","message":"slow down"}}"#;
        let meta = ResponseMeta {
            request_id: Some("req_1".into()),
            retry_after: Some(Duration::from_secs(4)),
            should_retry: Some(true),
        };
        let e = api_of(api_error(Some(429), body, meta));
        assert_eq!(e.status, Some(429));
        assert_eq!(e.kind, ApiErrorKind::RateLimit);
        assert_eq!(e.message, "slow down");
        assert_eq!(e.request_id.as_deref(), Some("req_1"));
        assert_eq!(e.retry_after, Some(Duration::from_secs(4)));
        assert_eq!(e.should_retry, Some(true));
    }

    #[test]
    fn unknown_error_type_passes_through() {
        let body = br#"{"type":"error","error":{"type":"brand_new_error","message":"hi"}}"#;
        let e = api_of(api_error(Some(418), body, ResponseMeta::default()));
        assert_eq!(e.kind, ApiErrorKind::Other("brand_new_error".into()));
        assert_eq!(e.message, "hi");
    }

    #[test]
    fn non_json_body_falls_back_to_status() {
        let cases: &[(Option<u16>, ApiErrorKind)] = &[
            (Some(400), ApiErrorKind::InvalidRequest),
            (Some(401), ApiErrorKind::Authentication),
            (Some(403), ApiErrorKind::Permission),
            (Some(404), ApiErrorKind::NotFound),
            (Some(413), ApiErrorKind::RequestTooLarge),
            (Some(429), ApiErrorKind::RateLimit),
            (Some(500), ApiErrorKind::Api),
            (Some(503), ApiErrorKind::Api),
            (Some(529), ApiErrorKind::Overloaded),
            (Some(418), ApiErrorKind::Other("http_418".into())),
            (None, ApiErrorKind::Other("unknown".into())),
        ];
        for (status, kind) in cases {
            let e = api_of(api_error(
                *status,
                b"<html>bad gateway</html>",
                ResponseMeta::default(),
            ));
            assert_eq!(&e.kind, kind, "status {status:?}");
            assert_eq!(e.status, *status);
            assert_eq!(e.message, "<html>bad gateway</html>");
        }

        // A JSON body without the expected `error.type` / `error.message` strings also falls back.
        let e = api_of(api_error(
            Some(502),
            br#"{"unexpected":true}"#,
            ResponseMeta::default(),
        ));
        assert_eq!(e.kind, ApiErrorKind::Api);

        // Fallback message is capped at 512 bytes.
        let long = vec![b'a'; 600];
        let e = api_of(api_error(Some(400), &long, ResponseMeta::default()));
        assert_eq!(e.message.len(), 512);
    }

    #[test]
    fn headers_request_id_retry_after_should_retry() {
        let h = headers(&[
            ("request-id", "req_123"),
            ("retry-after", "2"),
            ("x-should-retry", "false"),
        ]);
        let meta = ResponseMeta::from_headers(&h);
        assert_eq!(meta.request_id.as_deref(), Some("req_123"));
        assert_eq!(meta.retry_after, Some(Duration::from_secs(2)));
        assert_eq!(meta.should_retry, Some(false));

        let h = headers(&[("retry-after", "0.25"), ("x-should-retry", "true")]);
        let meta = ResponseMeta::from_headers(&h);
        assert_eq!(meta.retry_after, Some(Duration::from_millis(250)));
        assert_eq!(meta.should_retry, Some(true));

        // HTTP-date form is ignored.
        let h = headers(&[("retry-after", "Wed, 21 Oct 2015 07:28:00 GMT")]);
        assert_eq!(ResponseMeta::from_headers(&h).retry_after, None);

        // Garbage values are ignored, not errors.
        let h = headers(&[("retry-after", "-3"), ("x-should-retry", "maybe")]);
        let meta = ResponseMeta::from_headers(&h);
        assert_eq!(meta.retry_after, None);
        assert_eq!(meta.should_retry, None);
        assert_eq!(meta.request_id, None);
    }

    #[test]
    fn retry_after_ms_preferred_over_seconds() {
        let h = headers(&[("retry-after-ms", "1500"), ("retry-after", "9")]);
        assert_eq!(
            ResponseMeta::from_headers(&h).retry_after,
            Some(Duration::from_millis(1500))
        );

        // An unusable retry-after-ms falls back to retry-after.
        let h = headers(&[("retry-after-ms", "soon"), ("retry-after", "9")]);
        assert_eq!(
            ResponseMeta::from_headers(&h).retry_after,
            Some(Duration::from_secs(9))
        );
    }
}
