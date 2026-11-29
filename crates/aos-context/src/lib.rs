//! # aos-context
//!
//! Single responsibility: build the [`ContextPack`] for one node attempt — task card, KB entries,
//! file slices — under a hard token budget, with no model call.
//!
//! Invariants: `ContextPack::tokens <= budget` always (trim, or refuse so the router escalates);
//! tokens are counted with a [`TokenCounter`] (count_tokens), never estimated from characters;
//! item order is stable so the prompt prefix stays cacheable.
#![forbid(unsafe_code)]

use aos_core::{BoxFuture, TaskNode};
use serde::{Deserialize, Serialize};

/// Errors of aos-context.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The operation is not implemented yet (M0 stub).
    #[error("not implemented yet: {0}")]
    Unimplemented(&'static str),
}

/// Result alias for aos-context.
pub type Result<T> = std::result::Result<T, Error>;

/// One piece of context. Invariant: `tokens` was measured for exactly `text`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextItem {
    /// Where it came from (card id, kb id, `path:start-end`).
    pub source: String,
    /// Content.
    pub text: String,
    /// Measured token count.
    pub tokens: u64,
}

/// The first user message of a node conversation. Invariant: `tokens` is the sum of item tokens
/// and never exceeds the budget it was built for.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextPack {
    /// Items in render order.
    pub items: Vec<ContextItem>,
    /// Total tokens.
    pub tokens: u64,
}

/// Measures tokens (backed by aos-llm count_tokens, wired in the kernel).
pub trait TokenCounter: Send + Sync {
    /// Token count of `text` for the given model id.
    fn count<'a>(&'a self, model: &'a str, text: &'a str) -> BoxFuture<'a, Result<u64>>;
}

/// Builds context packs.
pub trait ContextAssembler: Send + Sync {
    /// Assembles the context for `node` within `budget_tokens`.
    fn assemble<'a>(
        &'a self,
        node: &'a TaskNode,
        budget_tokens: u64,
    ) -> BoxFuture<'a, Result<ContextPack>>;
}
