#![forbid(unsafe_code)]

pub mod capabilities;
pub mod chat;
pub mod decide;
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
pub use decide::{
    ChoiceOption, Decider, Decision, DecisionValue, ModelDecider, Question, QuestionKind,
};
pub use error::{Error, Result};
pub use provider::ModelProvider;
pub use spend::{
    AttemptScope, MIN_CLAMPED_MAX_TOKENS, Reservation, SpendError, SpendLedger, SpendLimit,
};
