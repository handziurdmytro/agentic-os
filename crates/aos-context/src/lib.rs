#![forbid(unsafe_code)]

use aos_core::{BoxFuture, TaskNode};
use serde::{Deserialize, Serialize};

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("not implemented yet: {0}")]
    Unimplemented(&'static str),
}

pub type Result<T> = std::result::Result<T, Error>;

/// Invariant: `tokens` was measured for exactly `text` (unchecked).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextItem {
    /// Card id, kb id or `path:start-end`.
    pub source: String,
    pub text: String,
    pub tokens: u64,
}

/// Invariant: `tokens` is the sum of item tokens and never exceeds the budget it was built for
/// (unchecked).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextPack {
    /// Render order, stable so the prompt prefix stays cacheable (unchecked).
    pub items: Vec<ContextItem>,
    pub tokens: u64,
}

/// Backed by aos-llm count_tokens; never estimated from characters (unchecked).
pub trait TokenCounter: Send + Sync {
    fn count<'a>(&'a self, model: &'a str, text: &'a str) -> BoxFuture<'a, Result<u64>>;
}

pub trait ContextAssembler: Send + Sync {
    fn assemble<'a>(
        &'a self,
        node: &'a TaskNode,
        budget_tokens: u64,
    ) -> BoxFuture<'a, Result<ContextPack>>;
}
