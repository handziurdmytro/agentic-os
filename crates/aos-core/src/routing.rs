use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{Effort, MicroUsd, Tier};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct RungKey {
    pub tier: Tier,
    pub effort: Effort,
    #[serde(default)]
    pub advisor: Option<Tier>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutingObservation {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub complexity: u8,
    pub tier: Tier,
    pub effort: Effort,
    #[serde(default)]
    pub advisor: Option<Tier>,
    pub passed: bool,
    pub cost: MicroUsd,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BucketStats {
    pub kind: String,
    pub complexity: u8,
    pub rung: RungKey,
    pub n: u64,
    pub passed: u64,
    pub cost_sum: MicroUsd,
}

pub fn aggregate(observations: &[RoutingObservation]) -> Vec<BucketStats> {
    let mut buckets: BTreeMap<(String, u8, RungKey), BucketStats> = BTreeMap::new();
    for o in observations {
        let rung = RungKey {
            tier: o.tier,
            effort: o.effort,
            advisor: o.advisor,
        };
        let stats = buckets
            .entry((o.kind.clone(), o.complexity, rung))
            .or_insert_with(|| BucketStats {
                kind: o.kind.clone(),
                complexity: o.complexity,
                rung,
                n: 0,
                passed: 0,
                cost_sum: MicroUsd(0),
            });
        stats.n = stats.n.saturating_add(1);
        stats.passed = stats.passed.saturating_add(u64::from(o.passed));
        stats.cost_sum = stats.cost_sum.saturating_add(o.cost);
    }
    buckets.into_values().collect()
}

pub fn tier_from_model_id(model: &str) -> Option<Tier> {
    [
        ("haiku", Tier::Haiku),
        ("sonnet", Tier::Sonnet),
        ("opus", Tier::Opus),
        ("fable", Tier::Fable),
    ]
    .into_iter()
    .find(|(name, _)| model.contains(name))
    .map(|(_, tier)| tier)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obs(kind: &str, complexity: u8, tier: Tier, passed: bool, cost: u64) -> RoutingObservation {
        RoutingObservation {
            kind: kind.into(),
            complexity,
            tier,
            effort: Effort::Low,
            advisor: None,
            passed,
            cost: MicroUsd(cost),
        }
    }

    #[test]
    fn aggregate_groups_by_kind_complexity_and_rung() {
        let all = [
            obs("a", 2, Tier::Haiku, true, 10),
            obs("a", 2, Tier::Haiku, false, 30),
            obs("a", 2, Tier::Sonnet, true, 100),
            obs("a", 3, Tier::Haiku, true, 5),
            obs("b", 2, Tier::Haiku, true, 7),
            obs("", 0, Tier::Haiku, false, 1),
        ];
        let stats = aggregate(&all);
        assert_eq!(stats.len(), 5);
        let first = stats
            .iter()
            .find(|s| s.kind == "a" && s.complexity == 2 && s.rung.tier == Tier::Haiku)
            .unwrap();
        assert_eq!(
            (first.n, first.passed, first.cost_sum),
            (2, 1, MicroUsd(40))
        );
        let unknown = stats.iter().find(|s| s.kind.is_empty()).unwrap();
        assert_eq!((unknown.complexity, unknown.n, unknown.passed), (0, 1, 0));
    }

    #[test]
    fn advisor_makes_its_own_rung() {
        let mut with = obs("a", 4, Tier::Sonnet, true, 9);
        with.advisor = Some(Tier::Opus);
        let stats = aggregate(&[obs("a", 4, Tier::Sonnet, true, 3), with]);
        assert_eq!(stats.len(), 2);
    }

    #[test]
    fn aggregate_is_ordered_and_empty_is_empty() {
        assert!(aggregate(&[]).is_empty());
        let stats = aggregate(&[
            obs("b", 1, Tier::Haiku, true, 1),
            obs("a", 1, Tier::Haiku, true, 1),
        ]);
        assert_eq!(stats[0].kind, "a");
    }

    #[test]
    fn observation_round_trips_and_defaults() {
        let raw = r#"{"tier":"haiku","effort":"low","passed":true,"cost":4,"extra":1}"#;
        let o: RoutingObservation = serde_json::from_str(raw).unwrap();
        assert_eq!(o.kind, "");
        assert_eq!(o.complexity, 0);
        let back: RoutingObservation =
            serde_json::from_value(serde_json::to_value(&o).unwrap()).unwrap();
        assert_eq!(back, o);
    }

    #[test]
    fn model_ids_map_to_tiers() {
        assert_eq!(tier_from_model_id("claude-haiku-5-5"), Some(Tier::Haiku));
        assert_eq!(tier_from_model_id("claude-fable-5-2"), Some(Tier::Fable));
        assert_eq!(tier_from_model_id("gpt-x"), None);
    }
}
