use aos_core::{BoxFuture, ProviderId};

use crate::capabilities::ModelCapabilities;
use crate::chat::{ChatRequest, ChatResponse};
use crate::error::Result;

/// Held as `Arc<dyn ModelProvider>` (test: tests/seam.rs::provider_is_dyn_compatible).
/// Contracts every implementation upholds:
/// - `send` runs `ChatRequest::validate` and `ModelCapabilities::check` before any I/O
///   (test: crates/aos-llm/tests/provider.rs::foreign_opaque_rejected_without_request, src/fake.rs::tests::rejected_request_not_recorded_and_script_kept).
/// - `send` returns `WrongProvider` for another provider's model and `Unsupported` for an unknown model
///   (test: crates/aos-llm/tests/provider.rs::wrong_provider_rejected_without_request, src/fake.rs::tests::rejected_request_not_recorded_and_script_kept).
/// - `send` returns `Opaque` parts verbatim
///   (test: crates/aos-llm/tests/provider.rs::thinking_round_trips_as_opaque).
/// - `send` never retries after output has begun (test: crates/aos-llm/src/transport_tests.rs::stream_not_retried_after_body_started).
/// - `count_tokens` is exact or `Unsupported`, never estimated, and has no side effects
///   (test: src/fake.rs::tests::count_tokens_neither_records_nor_consumes).
pub trait ModelProvider: Send + Sync {
    /// Every `ModelRef` this provider serves has this `provider` (unchecked).
    fn provider(&self) -> &ProviderId;

    /// `None` if this provider does not serve `model`
    /// (test: crates/aos-llm/tests/provider.rs::provider_is_dyn_compatible).
    fn capabilities(&self, model: &str) -> Option<ModelCapabilities>;

    fn send(&self, request: ChatRequest) -> BoxFuture<'_, Result<ChatResponse>>;

    fn count_tokens(&self, request: ChatRequest) -> BoxFuture<'_, Result<u64>>;
}
