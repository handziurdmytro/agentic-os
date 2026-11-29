//! The crate's error vocabulary and the retryability rule (kb/decisions/ADR-0003).

use std::time::Duration;

/// Errors of aos-llm. Display never includes request headers or the API key.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("ANTHROPIC_API_KEY is not set")]
    MissingApiKey,
    /// Client-side validation failure; the request was never sent.
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    /// HTTP error status or SSE error event.
    #[error("API error: {0}")]
    Api(ApiError),
    #[error("transport error: {0}")]
    Transport(#[source] reqwest::Error),
    #[error("failed to decode {context}: {source}")]
    Decode {
        context: &'static str,
        #[source]
        source: serde_json::Error,
    },
    /// Malformed or incomplete SSE/JSONL.
    #[error("stream error: {0}")]
    Stream(String),
    /// No price-table entry for this model id.
    #[error("no price for model {0}")]
    UnknownPrice(String),
    /// M0 leftover, removed by T-0014.
    #[error("not implemented yet: {0}")]
    Unimplemented(&'static str),
}

/// Result alias for aos-llm.
pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    /// True when repeating the same request may succeed.
    pub fn is_retryable(&self) -> bool {
        match self {
            Error::Api(e) => e.is_retryable(),
            Error::Transport(e) => e.is_timeout() || e.is_connect(),
            _ => false,
        }
    }
}

/// An error reported by the API. Invariant: `status` is None only for SSE error events.
#[derive(Debug, Clone, PartialEq)]
pub struct ApiError {
    pub status: Option<u16>,
    pub kind: ApiErrorKind,
    pub message: String,
    pub request_id: Option<String>,
    pub retry_after: Option<Duration>,
    /// The `x-should-retry` header; overrides the status/kind heuristic when present.
    pub should_retry: Option<bool>,
}

impl ApiError {
    fn is_retryable(&self) -> bool {
        if let Some(v) = self.should_retry {
            return v;
        }
        matches!(
            self.kind,
            ApiErrorKind::RateLimit | ApiErrorKind::Overloaded | ApiErrorKind::Api
        ) || matches!(self.status, Some(408 | 409 | 429))
            || self.status.is_some_and(|s| s >= 500)
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.kind.as_str())?;
        if let Some(s) = self.status {
            write!(f, " (status {s})")?;
        }
        write!(f, ": {}", self.message)?;
        if let Some(id) = &self.request_id {
            write!(f, " [request_id {id}]")?;
        }
        Ok(())
    }
}

/// The API's error `type`. Invariant: `Other` holds the raw string unchanged.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ApiErrorKind {
    InvalidRequest,
    Authentication,
    Permission,
    NotFound,
    RequestTooLarge,
    RateLimit,
    Api,
    Overloaded,
    Other(String),
}

impl ApiErrorKind {
    pub fn from_type(s: &str) -> Self {
        match s {
            "invalid_request_error" => Self::InvalidRequest,
            "authentication_error" => Self::Authentication,
            "permission_error" => Self::Permission,
            "not_found_error" => Self::NotFound,
            "request_too_large" => Self::RequestTooLarge,
            "rate_limit_error" => Self::RateLimit,
            "api_error" => Self::Api,
            "overloaded_error" => Self::Overloaded,
            other => Self::Other(other.to_owned()),
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::InvalidRequest => "invalid_request_error",
            Self::Authentication => "authentication_error",
            Self::Permission => "permission_error",
            Self::NotFound => "not_found_error",
            Self::RequestTooLarge => "request_too_large",
            Self::RateLimit => "rate_limit_error",
            Self::Api => "api_error",
            Self::Overloaded => "overloaded_error",
            Self::Other(s) => s,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn api(status: Option<u16>, ty: &str, should_retry: Option<bool>) -> Error {
        Error::Api(ApiError {
            status,
            kind: ApiErrorKind::from_type(ty),
            message: "m".into(),
            request_id: None,
            retry_after: None,
            should_retry,
        })
    }

    #[test]
    fn rate_limit_429_is_retryable() {
        assert!(api(Some(429), "rate_limit_error", None).is_retryable());
    }

    #[test]
    fn overloaded_529_is_retryable() {
        assert!(api(Some(529), "overloaded_error", None).is_retryable());
        assert!(api(Some(529), "weird", None).is_retryable());
    }

    #[test]
    fn invalid_request_400_not_retryable() {
        assert!(!api(Some(400), "invalid_request_error", None).is_retryable());
        assert!(!Error::InvalidRequest("x".into()).is_retryable());
    }

    #[test]
    fn auth_401_403_not_retryable() {
        assert!(!api(Some(401), "authentication_error", None).is_retryable());
        assert!(!api(Some(403), "permission_error", None).is_retryable());
    }

    #[test]
    fn should_retry_overrides_status() {
        assert!(!api(Some(529), "overloaded_error", Some(false)).is_retryable());
        assert!(api(Some(400), "invalid_request_error", Some(true)).is_retryable());
    }

    #[test]
    fn unknown_error_type_passes_through() {
        let k = ApiErrorKind::from_type("brand_new_error");
        assert_eq!(k, ApiErrorKind::Other("brand_new_error".into()));
        assert_eq!(k.as_str(), "brand_new_error");
        assert_eq!(ApiErrorKind::from_type("api_error").as_str(), "api_error");
    }
}
