#![forbid(unsafe_code)]

use aos_core::{Complexity, Effort, ModelChoice, Risk, Rung, Tier};
use serde::{Deserialize, Serialize};

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("not implemented yet: {0}")]
    Unimplemented(&'static str),
}

pub type Result<T> = std::result::Result<T, Error>;

const fn m(tier: Tier, effort: Effort, advisor: Option<Tier>) -> Rung {
    Rung::Model(ModelChoice {
        tier,
        effort,
        advisor,
    })
}

/// The routing ladder, cheapest first (ADR-0004). Invariant: strictly increasing expected
/// capability and cost per call (unchecked).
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

/// Invariant: `failed_attempts` counts failed verifications of this node so far (unchecked).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteInput {
    /// Node kind (statistics bucket).
    pub kind: String,
    pub complexity: Complexity,
    pub risk: Risk,
    /// Whether the node needs irreversible tools or `unsafe`.
    pub irreversible: bool,
    /// Whether a KB pattern covers this node kind.
    pub kb_pattern: bool,
    pub failed_attempts: u8,
}

/// Decides by policy and statistics, never by a model call (ADR-0004). With under 20
/// observations in a bucket the complexity table decides, otherwise the expected-cost rule
/// (docs/ARCHITECTURE.md) (unchecked).
pub trait Router: Send + Sync {
    /// The rung for the next attempt of a node, never below `Rung::NoLlm` or above the top of
    /// `LADDER` (unchecked).
    fn route(&self, input: &RouteInput) -> Result<Rung>;
    /// The rung after `current` failed verification, or `None` when the node must go back to
    /// the planner (two consecutive failures, or the top of the ladder). Escalation moves
    /// strictly up the ladder (unchecked).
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
