//! Error type of aos-model.

use aos_core::{ModelRef, ProviderId};

/// Errors of the model seam.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The model lacks a feature the request hinted; hints are never dropped silently.
    #[error("{model} does not support {feature}")]
    Unsupported {
        model: ModelRef,
        feature: &'static str,
    },
    /// The request names a model of another provider.
    #[error("provider {expected} cannot serve {got}")]
    WrongProvider { expected: ProviderId, got: ModelRef },
    /// An opaque part produced by another model was put into a request.
    #[error("opaque part from {part_model} cannot be sent to {request_model}")]
    ForeignOpaque {
        part_model: ModelRef,
        request_model: ModelRef,
    },
    /// The request is malformed.
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    /// The provider failed; `retryable` tells the caller whether a retry may help.
    #[error("provider error (retryable: {retryable}): {message}")]
    Provider { retryable: bool, message: String },
    /// The spend cap or request rate limit refused the call.
    #[error(transparent)]
    Spend(#[from] crate::spend::SpendError),
}

/// Result alias for aos-model.
pub type Result<T> = std::result::Result<T, Error>;
