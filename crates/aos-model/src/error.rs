use aos_core::{ModelRef, ProviderId};

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("{model} does not support {feature}")]
    Unsupported {
        model: ModelRef,
        feature: &'static str,
    },
    #[error("provider {expected} cannot serve {got}")]
    WrongProvider { expected: ProviderId, got: ModelRef },
    #[error("opaque part from {part_model} cannot be sent to {request_model}")]
    ForeignOpaque {
        part_model: ModelRef,
        request_model: ModelRef,
    },
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    #[error("provider error (retryable: {retryable}): {message}")]
    Provider { retryable: bool, message: String },
    #[error(transparent)]
    Spend(#[from] crate::spend::SpendError),
    #[error("decider busy: {0}")]
    Busy(String),
    #[error("unusable decision: {0}")]
    Unusable(String),
}

pub type Result<T> = std::result::Result<T, Error>;
