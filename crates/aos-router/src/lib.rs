#![forbid(unsafe_code)]

use aos_core::{Complexity, Effort, ModelChoice, Risk, Rung, Tier};
use serde::{Deserialize, Serialize};

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("the provider serves no model of the routing ladder")]
    NoUsableRung,
}

pub type Result<T> = std::result::Result<T, Error>;

const fn m(tier: Tier, effort: Effort, advisor: Option<Tier>) -> Rung {
    Rung::Model(ModelChoice {
        tier,
        effort,
        advisor,
    })
}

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

pub fn model_id(tier: Tier) -> &'static str {
    match tier {
        Tier::Haiku => "claude-haiku-5-5",
        Tier::Sonnet => "claude-sonnet-5-5",
        Tier::Opus => "claude-opus-5-5",
        Tier::Fable => "claude-fable-5-2",
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteInput {
    pub kind: String,
    pub complexity: Complexity,
    pub risk: Risk,
    pub irreversible: bool,
    pub kb_pattern: bool,
    pub failed_attempts: u8,
}

pub trait Router: Send + Sync {
    fn route(&self, input: &RouteInput) -> Result<Rung>;
    fn escalate(&self, input: &RouteInput, current: Rung) -> Result<Option<Rung>>;
}

fn start_index(complexity: Complexity) -> usize {
    match complexity.get() {
        1 => 1,
        2 => 2,
        3 => 4,
        4 => 5,
        _ => 7,
    }
}

#[derive(Debug, Clone)]
pub struct PolicyRouter {
    usable: Vec<usize>,
}

impl PolicyRouter {
    pub fn new(available: impl Fn(&str) -> bool, advisor_ok: impl Fn(&str, &str) -> bool) -> Self {
        let usable = LADDER
            .iter()
            .enumerate()
            .filter_map(|(i, rung)| match rung {
                Rung::Model(c) if available(model_id(c.tier)) => match c.advisor {
                    None => Some(i),
                    Some(a) => {
                        let (exec, adv) = (model_id(c.tier), model_id(a));
                        (available(adv) && advisor_ok(exec, adv)).then_some(i)
                    }
                },
                _ => None,
            })
            .collect();
        Self { usable }
    }

    fn position_at_or_above(&self, ladder_index: usize) -> Result<usize> {
        if let Some(p) = self.usable.iter().position(|&i| i >= ladder_index) {
            return Ok(p);
        }
        self.usable.len().checked_sub(1).ok_or(Error::NoUsableRung)
    }
}

impl Router for PolicyRouter {
    fn route(&self, input: &RouteInput) -> Result<Rung> {
        let base = self.position_at_or_above(start_index(input.complexity))?;
        let up = usize::from(input.irreversible) + usize::from(input.failed_attempts);
        let pos = base.saturating_add(up);
        let pos = if input.kb_pattern {
            pos.saturating_sub(1)
        } else {
            pos
        };
        let top = self.usable.len().saturating_sub(1);
        let index = self.usable.get(pos.min(top)).ok_or(Error::NoUsableRung)?;
        LADDER.get(*index).copied().ok_or(Error::NoUsableRung)
    }

    fn escalate(&self, _input: &RouteInput, current: Rung) -> Result<Option<Rung>> {
        if self.usable.is_empty() {
            return Err(Error::NoUsableRung);
        }
        let current_index = LADDER.iter().position(|r| *r == current).unwrap_or(0);
        Ok(self
            .usable
            .iter()
            .find(|&&i| i > current_index)
            .and_then(|&i| LADDER.get(i).copied()))
    }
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

    fn all() -> PolicyRouter {
        PolicyRouter::new(|_| true, |_, _| false)
    }

    fn with_advisor() -> PolicyRouter {
        PolicyRouter::new(|_| true, |_, _| true)
    }

    fn advised(rung: Rung) -> (Tier, Effort, Option<Tier>) {
        match rung {
            Rung::Model(c) => (c.tier, c.effort, c.advisor),
            Rung::NoLlm => panic!("NoLlm routed"),
        }
    }

    fn input(c: u8) -> RouteInput {
        RouteInput {
            kind: "agent".into(),
            complexity: Complexity::new(c).unwrap(),
            risk: Risk::Low,
            irreversible: false,
            kb_pattern: false,
            failed_attempts: 0,
        }
    }

    fn choice(rung: Rung) -> (Tier, Effort) {
        match rung {
            Rung::Model(c) => {
                assert!(c.advisor.is_none());
                (c.tier, c.effort)
            }
            Rung::NoLlm => panic!("NoLlm routed"),
        }
    }

    #[test]
    fn start_rungs_follow_complexity_table() {
        let r = all();
        let expect = [
            (1, Tier::Haiku, Effort::Low),
            (2, Tier::Haiku, Effort::High),
            (3, Tier::Sonnet, Effort::Medium),
            (4, Tier::Opus, Effort::Medium),
            (5, Tier::Opus, Effort::High),
        ];
        for (c, tier, effort) in expect {
            assert_eq!(choice(r.route(&input(c)).unwrap()), (tier, effort), "c={c}");
        }
    }

    #[test]
    fn adjustments_move_along_usable_ladder() {
        let r = all();
        let mut i = input(3);
        i.irreversible = true;
        assert_eq!(
            choice(r.route(&i).unwrap()),
            (Tier::Opus, Effort::Medium),
            "advisor rung skipped"
        );
        i.failed_attempts = 1;
        assert_eq!(choice(r.route(&i).unwrap()), (Tier::Opus, Effort::High));
        let mut low = input(1);
        low.kb_pattern = true;
        assert_eq!(
            choice(r.route(&low).unwrap()),
            (Tier::Haiku, Effort::Low),
            "never below haiku/low"
        );
        let mut top = input(5);
        top.failed_attempts = 9;
        assert_eq!(choice(r.route(&top).unwrap()), (Tier::Fable, Effort::High));
    }

    #[test]
    fn escalation_skips_advisor_and_ends_at_top() {
        let r = all();
        let i = input(3);
        let start = r.route(&i).unwrap();
        let next = r.escalate(&i, start).unwrap().unwrap();
        assert_eq!(choice(next), (Tier::Opus, Effort::Medium));
        let top = m(Tier::Fable, Effort::High, None);
        assert_eq!(r.escalate(&i, top).unwrap(), None);
    }

    #[test]
    fn missing_models_are_skipped_upward() {
        let r = PolicyRouter::new(|id| id != "claude-haiku-5-5", |_, _| true);
        assert_eq!(
            choice(r.route(&input(1)).unwrap()),
            (Tier::Sonnet, Effort::Low)
        );
        let no_fable = PolicyRouter::new(|id| id != "claude-fable-5-2", |_, _| true);
        let top = m(Tier::Opus, Effort::High, None);
        assert_eq!(no_fable.escalate(&input(5), top).unwrap(), None);
        let none = PolicyRouter::new(|_| false, |_, _| true);
        assert!(matches!(none.route(&input(1)), Err(Error::NoUsableRung)));
    }

    #[test]
    fn advisor_rung_needs_advisor_ok() {
        let r = all();
        let plain = r.route(&input(4)).unwrap();
        assert_eq!(advised(plain), (Tier::Opus, Effort::Medium, None));
        let r = with_advisor();
        let rung = r.route(&input(4)).unwrap();
        assert_eq!(
            advised(rung),
            (Tier::Sonnet, Effort::Medium, Some(Tier::Opus))
        );
    }

    #[test]
    fn advisor_rung_needs_both_models_and_the_pair() {
        let no_opus = PolicyRouter::new(|id| id != "claude-opus-5-5", |_, _| true);
        assert_eq!(
            advised(no_opus.route(&input(4)).unwrap()),
            (Tier::Fable, Effort::High, None)
        );
        let seen = std::cell::RefCell::new(Vec::new());
        let pair = PolicyRouter::new(
            |_| true,
            |e, a| {
                seen.borrow_mut().push((e.to_owned(), a.to_owned()));
                false
            },
        );
        assert_eq!(
            advised(pair.route(&input(4)).unwrap()),
            (Tier::Opus, Effort::Medium, None)
        );
        assert_eq!(
            seen.into_inner(),
            vec![("claude-sonnet-5-5".to_owned(), "claude-opus-5-5".to_owned())]
        );
    }

    #[test]
    fn escalation_walks_through_the_advisor_rung() {
        let r = with_advisor();
        let i = input(3);
        let start = r.route(&i).unwrap();
        assert_eq!(advised(start), (Tier::Sonnet, Effort::Medium, None));
        let advisor_rung = r.escalate(&i, start).unwrap().unwrap();
        assert_eq!(
            advised(advisor_rung),
            (Tier::Sonnet, Effort::Medium, Some(Tier::Opus))
        );
        let opus = r.escalate(&i, advisor_rung).unwrap().unwrap();
        assert_eq!(advised(opus), (Tier::Opus, Effort::Medium, None));
    }
}
