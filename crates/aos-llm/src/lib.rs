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
