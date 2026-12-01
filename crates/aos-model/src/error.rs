use aos_core::{ModelRef, ProviderId};

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// A hinted feature is rejected, never silently dropped
    /// (test: tests/seam.rs::unsupported_hint_rejected_before_send, src/fake.rs::tests::rejected_request_not_recorded_and_script_kept).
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
    /// `retryable` is the provider's verdict on whether a retry may help (unchecked).
    #[error("provider error (retryable: {retryable}): {message}")]
    Provider { retryable: bool, message: String },
    #[error(transparent)]
    Spend(#[from] crate::spend::SpendError),
}

pub type Result<T> = std::result::Result<T, Error>;
