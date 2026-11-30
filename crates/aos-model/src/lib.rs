//! # aos-model
//!
//! Single responsibility: the provider-neutral model seam (ADR-0009): neutral chat types, per-model
//! capabilities and the [`ModelProvider`] trait. Adapters (Anthropic, OpenAI-compatible) live in
//! their own crates; consumers depend on this crate only.
//!
//! Feature `fake` enables [`fake::FakeProvider`], a scripted provider for consumer tests.
#![forbid(unsafe_code)]

pub mod capabilities;
pub mod chat;
pub mod error;
#[cfg(feature = "fake")]
pub mod fake;
pub mod provider;
pub mod spend;

pub use capabilities::ModelCapabilities;
pub use chat::{
    CacheHint, ChatMessage, ChatRequest, ChatResponse, Cost, Part, Role, StopReason, ToolSpec,
    Usage,
};
pub use error::{Error, Result};
pub use provider::ModelProvider;
pub use spend::{Reservation, SpendError, SpendLedger, SpendLimit};
