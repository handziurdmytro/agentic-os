//! # aos-api
//!
//! Single responsibility: expose the kernel over HTTP and WebSocket (axum, from M2): submit
//! requests, stream events, cancel, inspect budgets. No business logic lives here.
//!
//! Invariants: the API never returns or logs the Anthropic API key; every endpoint is a thin
//! translation onto `aos_kernel::Kernel`.
#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};

/// Server configuration. Invariant: `bind` is a valid `host:port`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiConfig {
    /// Listen address.
    pub bind: String,
}

impl Default for ApiConfig {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:7420".into(),
        }
    }
}
