//! Model tiers, effort levels and routing-ladder rungs (kb/decisions/ADR-0004).

use serde::{Deserialize, Serialize};

/// Model family. Invariant: the derived order is cheapest → strongest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tier {
    /// claude-haiku-5-5
    Haiku,
    /// claude-sonnet-5-5
    Sonnet,
    /// claude-opus-5-5
    Opus,
    /// claude-fable-5-2
    Fable,
}

/// Thinking effort (`output_config.effort`). Invariant: the derived order is least → most effort.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effort {
    /// low
    Low,
    /// medium
    Medium,
    /// high
    High,
    /// xhigh
    Xhigh,
    /// max
    Max,
}

/// A model configuration for one node conversation. Invariant: fixed for the whole conversation
/// (tools and top-level effort never change inside a node); `advisor`, when set, is at least as
/// capable as `tier`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ModelChoice {
    /// Executor model family.
    pub tier: Tier,
    /// Executor effort.
    pub effort: Effort,
    /// Advisor model family, if the advisor tool is enabled.
    pub advisor: Option<Tier>,
}

/// One rung of the routing ladder. Invariant: `NoLlm` is the cheapest rung.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Rung {
    /// T0: deterministic tooling only (rustfmt, rg, cargo, scripts).
    NoLlm,
    /// A model call with the given configuration.
    Model(ModelChoice),
}
