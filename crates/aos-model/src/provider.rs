//! The model seam trait.

use aos_core::{BoxFuture, ProviderId};

use crate::capabilities::ModelCapabilities;
use crate::chat::{ChatRequest, ChatResponse};
use crate::error::Result;

/// A model provider. Dyn-compatible (ADR-0007): hold it as `Arc<dyn ModelProvider>`.
///
/// Contracts every implementation upholds:
/// - `send` calls [`ChatRequest::validate`] and [`ModelCapabilities::check`] before any I/O, and
///   returns `WrongProvider` for a model of another provider and `Unsupported` for an unknown
///   model. It never retries after output has begun. `Opaque` parts are returned verbatim.
/// - `count_tokens` is exact or `Unsupported`; it never estimates (no character counting) and has
///   no side effects.
pub trait ModelProvider: Send + Sync {
    /// The provider id; every `ModelRef` this provider serves has this `provider`.
    fn provider(&self) -> &ProviderId;

    /// Capabilities of `model`, or `None` if this provider does not serve it.
    fn capabilities(&self, model: &str) -> Option<ModelCapabilities>;

    fn send(&self, request: ChatRequest) -> BoxFuture<'_, Result<ChatResponse>>;

    fn count_tokens(&self, request: ChatRequest) -> BoxFuture<'_, Result<u64>>;
}
