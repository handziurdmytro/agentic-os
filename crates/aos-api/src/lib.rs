#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};

/// Invariant: `bind` is a valid `host:port` (unchecked).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiConfig {
    pub bind: String,
}

impl Default for ApiConfig {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:7420".into(),
        }
    }
}
