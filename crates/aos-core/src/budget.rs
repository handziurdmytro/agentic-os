//! Budgets, spend and money.

use serde::{Deserialize, Serialize};

/// Money in integer micro-USD (1 USD = 1_000_000). Invariant: never negative, never floating point.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct MicroUsd(pub u64);

impl MicroUsd {
    /// Saturating addition (a budget overflow must never wrap to a small number).
    pub fn saturating_add(self, other: MicroUsd) -> MicroUsd {
        MicroUsd(self.0.saturating_add(other.0))
    }
}

/// Upper bounds for a request or a node. Invariant: every field is a hard ceiling; `None`
/// means "inherit from the parent budget", never "unlimited".
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Budget {
    /// Maximum total cost.
    pub max_cost: Option<MicroUsd>,
    /// Maximum prompt tokens assembled into one model call (context assembler ceiling).
    pub max_context_tokens: Option<u64>,
    /// Maximum output tokens per model call.
    pub max_output_tokens: Option<u64>,
    /// Maximum attempts (initial + escalations) for one node.
    pub max_attempts: Option<u8>,
    /// Maximum wall-clock seconds.
    pub max_wall_secs: Option<u64>,
}

/// What has been spent so far. Invariant: monotonically non-decreasing over a session.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spend {
    /// Total cost.
    pub cost: MicroUsd,
    /// Uncached input tokens.
    pub input_tokens: u64,
    /// Input tokens written to the prompt cache.
    pub cache_write_tokens: u64,
    /// Input tokens read from the prompt cache.
    pub cache_read_tokens: u64,
    /// Output tokens (including thinking).
    pub output_tokens: u64,
}

impl Budget {
    /// True when `spend` has not exceeded the cost ceiling.
    pub fn allows(&self, spend: &Spend) -> bool {
        self.max_cost.is_none_or(|max| spend.cost <= max)
    }
}
