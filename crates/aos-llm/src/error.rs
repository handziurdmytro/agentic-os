use std::time::Duration;

/// Display never includes request headers or the API key. (unchecked)
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("ANTHROPIC_API_KEY is not set")]
    MissingApiKey,
    /// The request was never sent. (unchecked)
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    #[error("API error: {0}")]
    Api(ApiError),
    #[error("transport error: {0}")]
    Transport(#[source] reqwest::Error),
    /// Invariant: carries no input value, only the serde category and the position of the
    /// failure. Built by [`Error::decode`]. (test: src/error.rs::tests::decode_display_has_no_value)
    #[error("failed to decode {context}: {category} at line {line} column {column}")]
    Decode {
        context: &'static str,
        category: DecodeCategory,
        line: usize,
        column: usize,
    },
    #[error("stream error: {0}")]
    Stream(String),
    #[error("no price for model {0}")]
    UnknownPrice(String),
    /// Raised before the billed request is sent. Never retryable: the same request cannot fit a
    /// cap that is already spent. (unchecked)
    #[error("spend limit: {0}")]
    Spend(#[from] aos_model::SpendError),
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    /// `Api` follows `ApiError::should_retry` first, then the kinds rate_limit, overloaded and api
    /// and statuses 408, 409, 429, 5xx. (test: src/error.rs::tests::should_retry_overrides_status, src/error.rs::tests::overloaded_529_is_retryable)
    /// A `Transport` error that is neither a timeout nor a connect failure is not retried.
    /// (test: src/transport_tests.rs::error_body_read_failure_not_retried)
    /// Every variant other than `Api` and `Transport` is false.
    /// (test: src/error.rs::tests::invalid_request_400_not_retryable)
    pub fn is_retryable(&self) -> bool {
        match self {
            Error::Api(e) => e.is_retryable(),
            Error::Transport(e) => e.is_timeout() || e.is_connect(),
            _ => false,
        }
    }

    /// The `err` message is dropped because serde_json quotes the offending value in it.
    /// (test: src/error.rs::tests::decode_display_has_no_value)
    pub fn decode(context: &'static str, err: &serde_json::Error) -> Self {
        Error::Decode {
            context,
            category: err.classify().into(),
            line: err.line(),
            column: err.column(),
        }
    }
}

/// Invariant: mirrors `serde_json::error::Category` one-to-one. (test: src/error.rs::tests::decode_category_maps)
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[non_exhaustive]
pub enum DecodeCategory {
    Syntax,
    Data,
    Eof,
    Io,
}

impl std::fmt::Display for DecodeCategory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Syntax => "syntax",
            Self::Data => "data",
            Self::Eof => "eof",
            Self::Io => "io",
        })
    }
}

impl From<serde_json::error::Category> for DecodeCategory {
    fn from(c: serde_json::error::Category) -> Self {
        match c {
            serde_json::error::Category::Syntax => Self::Syntax,
            serde_json::error::Category::Data => Self::Data,
            serde_json::error::Category::Eof => Self::Eof,
            serde_json::error::Category::Io => Self::Io,
        }
    }
}

/// Invariant: `status` is None only for SSE error events. (unchecked)
#[derive(Debug, Clone, PartialEq)]
pub struct ApiError {
    pub status: Option<u16>,
    pub kind: ApiErrorKind,
    pub message: String,
    pub request_id: Option<String>,
    pub retry_after: Option<Duration>,
    /// The `x-should-retry` header; overrides the status/kind heuristic when present.
    /// (test: src/error.rs::tests::should_retry_overrides_status)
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

/// Invariant: `Other` holds the raw API `type` string unchanged. (test: src/error.rs::tests::unknown_error_type_passes_through)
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

    #[derive(Debug, serde::Deserialize)]
    #[allow(dead_code)]
    struct Narrow {
        x: u32,
    }

    #[test]
    fn decode_display_has_no_value() {
        let serde_err = serde_json::from_str::<Narrow>(r#"{"x":"SECRET"}"#).unwrap_err();
        assert!(serde_err.to_string().contains("SECRET"));
        let e = Error::decode("tool input", &serde_err);
        assert!(!e.to_string().contains("SECRET"), "Display leaked: {e}");
        assert!(!format!("{e:?}").contains("SECRET"), "Debug leaked: {e:?}");
    }

    #[test]
    fn decode_keeps_position() {
        let serde_err = serde_json::from_str::<Narrow>("{\n\"x\":\"SECRET\"}").unwrap_err();
        let e = Error::decode("tool input", &serde_err);
        let Error::Decode {
            context,
            category,
            line,
            column,
        } = &e
        else {
            panic!("not a Decode error: {e:?}")
        };
        assert_eq!(*context, "tool input");
        assert_eq!(*category, DecodeCategory::Data);
        assert_eq!(*line, serde_err.line());
        assert_eq!(*column, serde_err.column());
        assert_eq!(*line, 2);
        assert_eq!(
            e.to_string(),
            format!(
                "failed to decode tool input: data at line {} column {}",
                serde_err.line(),
                serde_err.column()
            )
        );
    }

    #[test]
    fn decode_category_maps() {
        struct FailRead;
        impl std::io::Read for FailRead {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("broken pipe"))
            }
        }

        let cat = |err: serde_json::Error| match Error::decode("t", &err) {
            Error::Decode { category, .. } => category,
            other => panic!("not a Decode error: {other:?}"),
        };
        assert_eq!(
            cat(serde_json::from_str::<Narrow>("{x}").unwrap_err()),
            DecodeCategory::Syntax
        );
        assert_eq!(
            cat(serde_json::from_str::<Narrow>(r#"{"x":"SECRET"}"#).unwrap_err()),
            DecodeCategory::Data
        );
        assert_eq!(
            cat(serde_json::from_str::<Narrow>("").unwrap_err()),
            DecodeCategory::Eof
        );
        assert_eq!(
            cat(serde_json::from_reader::<_, Narrow>(FailRead).unwrap_err()),
            DecodeCategory::Io
        );
    }

    #[test]
    fn unknown_error_type_passes_through() {
        let k = ApiErrorKind::from_type("brand_new_error");
        assert_eq!(k, ApiErrorKind::Other("brand_new_error".into()));
        assert_eq!(k.as_str(), "brand_new_error");
        assert_eq!(ApiErrorKind::from_type("api_error").as_str(), "api_error");
    }
}
