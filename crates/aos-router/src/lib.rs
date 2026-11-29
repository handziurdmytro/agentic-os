//! # aos-router
//!
//! Single responsibility: decide which rung of the routing ladder runs a node attempt, and which
//! rung comes next after a failed verification — by policy and statistics, never by a model call
//! (kb/decisions/ADR-0004).
//!
//! Invariants: escalation moves strictly up the ladder; the router never picks a rung below
//! [`Rung::NoLlm`] or above the top; with <20 observations in a bucket the complexity table
//! decides, otherwise the expected-cost rule (docs/ARCHITECTURE.md).
#![forbid(unsafe_code)]

use aos_core::{Complexity, Effort, ModelChoice, Risk, Rung, Tier};
use serde::{Deserialize, Serialize};

/// Errors of aos-router.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The operation is not implemented yet (M0 stub).
    #[error("not implemented yet: {0}")]
    Unimplemented(&'static str),
}

/// Result alias for aos-router.
pub type Result<T> = std::result::Result<T, Error>;

const fn m(tier: Tier, effort: Effort, advisor: Option<Tier>) -> Rung {
    Rung::Model(ModelChoice {
        tier,
        effort,
        advisor,
    })
}

/// The routing ladder, cheapest first (ADR-0004). Invariant: strictly increasing expected
/// capability and cost per call.
pub const LADDER: [Rung; 9] = [
    Rung::NoLlm,
    m(Tier::Haiku, Effort::Low, None),
    m(Tier::Haiku, Effort::High, None),
    m(Tier::Sonnet, Effort::Low, None),
    m(Tier::Sonnet, Effort::Medium, None),
    m(Tier::Sonnet, Effort::Medium, Some(Tier::Opus)),
    m(Tier::Opus, Effort::Medium, None),
    m(Tier::Opus, Effort::High, None),
    m(Tier::Fable, Effort::High, None),
];

/// What the router knows about a node attempt. Invariant: `failed_attempts` counts failed
/// verifications of this node so far.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteInput {
    /// Node kind (statistics bucket).
    pub kind: String,
    /// Planner complexity.
    pub complexity: Complexity,
    /// Node risk.
    pub risk: Risk,
    /// Whether the node needs irreversible tools or `unsafe`.
    pub irreversible: bool,
    /// Whether a KB pattern covers this node kind.
    pub kb_pattern: bool,
    /// Failed verifications so far.
    pub failed_attempts: u8,
}

/// Routing policy.
pub trait Router: Send + Sync {
    /// The rung for the next attempt of a node.
    fn route(&self, input: &RouteInput) -> Result<Rung>;
    /// The rung after `current` failed verification, or `None` when the node must go back to
    /// the planner (two consecutive failures, or the top of the ladder).
    fn escalate(&self, input: &RouteInput, current: Rung) -> Result<Option<Rung>>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ladder_starts_without_llm_and_ends_at_fable() {
        assert_eq!(LADDER[0], Rung::NoLlm);
        assert_eq!(LADDER[8], m(Tier::Fable, Effort::High, None));
        let tiers: Vec<Tier> = LADDER
            .iter()
            .filter_map(|r| match r {
                Rung::Model(c) => Some(c.tier),
                Rung::NoLlm => None,
            })
            .collect();
        assert!(
            tiers.windows(2).all(|w| w[0] <= w[1]),
            "tiers never go down the ladder"
        );
    }
}
