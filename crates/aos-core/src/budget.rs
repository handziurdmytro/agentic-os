use serde::{Deserialize, Serialize};

/// Integer micro-USD: 1 USD = 1_000_000.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct MicroUsd(pub u64);

impl MicroUsd {
    /// Saturates at `u64::MAX`; never wraps to a small number. (unchecked)
    pub fn saturating_add(self, other: MicroUsd) -> MicroUsd {
        MicroUsd(self.0.saturating_add(other.0))
    }
}

/// Every field is a hard ceiling; `None` means "inherit from the parent budget", never
/// "unlimited". (unchecked)
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Budget {
    pub max_cost: Option<MicroUsd>,
    /// Per model call: prompt tokens the context assembler may put into one call.
    pub max_context_tokens: Option<u64>,
    pub max_output_tokens: Option<u64>,
    /// Initial attempt plus escalations.
    pub max_attempts: Option<u8>,
    pub max_wall_secs: Option<u64>,
}

/// Either one response (`ModelResponded.spend`) or a running total; a running total only grows.
/// (unchecked)
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spend {
    pub cost: MicroUsd,
    /// Excludes cache reads and writes.
    pub input_tokens: u64,
    pub cache_write_tokens: u64,
    pub cache_read_tokens: u64,
    /// Includes thinking tokens.
    pub output_tokens: u64,
}

impl Budget {
    /// Checks only `max_cost`; every other ceiling is ignored here. (unchecked)
    pub fn allows(&self, spend: &Spend) -> bool {
        self.max_cost.is_none_or(|max| spend.cost <= max)
    }
}
