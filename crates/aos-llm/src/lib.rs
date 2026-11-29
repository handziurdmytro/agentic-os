//! # aos-llm
//!
//! Single responsibility: AOS's own typed client for the Anthropic Messages API — request and
//! response types, SSE streaming, tool-use blocks, prompt-cache controls, effort/thinking config,
//! the advisor tool, the Batch API, count_tokens, retries honoring `retry-after`, typed errors and
//! cost accounting from a price table (kb/decisions/ADR-0003).
//!
//! Invariants: the API key is read only here, only from `ANTHROPIC_API_KEY`, and is never logged;
//! unknown response fields and enum variants deserialize; tests use wiremock fixtures, never the
//! real API. M0: the [`ModelProvider`] seam and placeholder types; M1 (T-0001..) fills them in.
#![forbid(unsafe_code)]

mod error;
pub use error::{ApiError, ApiErrorKind, Error, Result};

pub mod advisor;
pub mod api_error;
pub mod batch;
pub mod config;
pub mod cost;
pub mod messages;
pub mod model;
pub mod provider;
pub mod retry;
pub mod schema;
pub mod sse;
pub mod stream;
pub mod tools;
pub mod transport;
pub mod types;

use aos_core::BoxFuture;
use serde::{Deserialize, Serialize};

/// Placeholder for the typed Messages request (replaced in M1).
/// Invariant: `body` is a JSON object accepted by `POST /v1/messages`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MessageRequest {
    pub body: serde_json::Value,
}

/// Placeholder for the typed Messages response (replaced in M1).
/// Invariant: `body` is the JSON object returned by the API, unmodified.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MessageResponse {
    pub body: serde_json::Value,
}

/// A source of model completions. The only seam through which AOS talks to a model; a fake
/// implementation backs every test above aos-llm.
pub trait ModelProvider: Send + Sync {
    /// Sends one Messages request and returns the complete response.
    fn send(&self, request: MessageRequest) -> BoxFuture<'_, Result<MessageResponse>>;
    /// Counts the input tokens `request` would use (`POST /v1/messages/count_tokens`).
    fn count_tokens(&self, request: MessageRequest) -> BoxFuture<'_, Result<u64>>;
}
