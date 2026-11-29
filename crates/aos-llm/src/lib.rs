//! # aos-llm
//!
//! Single responsibility: AOS's own typed client for the Anthropic Messages API — request and
//! response types, SSE streaming, tool-use blocks, prompt-cache controls, effort/thinking config,
//! the advisor tool, the Batch API, count_tokens, retries honoring `retry-after`, typed errors and
//! cost accounting from a price table (kb/decisions/ADR-0003).
//!
//! Adapter role (ADR-0009): [`AnthropicProvider`] implements `aos_model::ModelProvider`, mapping
//! neutral chat types to the Anthropic wire types; consumers depend on aos-model only.
//!
//! Invariants: the API key is read only here, only from `ANTHROPIC_API_KEY`, and is never logged;
//! unknown response fields and enum variants deserialize; tests use wiremock fixtures, never the
//! real API. Status: M1, the client surface and the provider adapter are implemented.
#![forbid(unsafe_code)]

mod convert;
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

pub use advisor::AdvisorTool;
pub use batch::BatchClient;
pub use config::{GenerationConfig, OutputFormat, ThinkingMode};
pub use cost::{PricingMode, cost, spend};
pub use messages::MessagesClient;
pub use model::Model;
pub use provider::AnthropicProvider;
pub use stream::StreamEvent;
pub use tools::{ToolChoice, ToolDefinition};
pub use transport::{ApiKey, ClientConfig};
pub use types::cache::{CacheControl, CacheTtl};
pub use types::content::{ContentBlock, Message, Role};
pub use types::request::{MessagesRequest, Tool};
pub use types::response::{MessageResponse, StopReason, Usage};
