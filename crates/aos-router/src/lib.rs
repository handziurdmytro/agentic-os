#![forbid(unsafe_code)]

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, PoisonError};

use aos_core::{
    BucketStats, Complexity, Effort, MicroUsd, ModelChoice, NodeId, Risk, Rung, RungKey, Tier,
};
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
    #[serde(default)]
    pub node: Option<NodeId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteSource {
    Policy,
    Stats,
    Pooled,
    Explore,
    Budget,
}

impl RouteSource {
    pub fn as_str(self) -> &'static str {
        match self {
            RouteSource::Policy => "policy",
            RouteSource::Stats => "stats",
            RouteSource::Pooled => "pooled",
            RouteSource::Explore => "explore",
            RouteSource::Budget => "budget",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteReason {
    pub source: RouteSource,
    pub expected_cost: MicroUsd,
    pub n: u32,
}

impl RouteReason {
    pub fn policy() -> Self {
        Self {
            source: RouteSource::Policy,
            expected_cost: MicroUsd(0),
            n: 0,
        }
    }
}

pub trait Router: Send + Sync {
    fn route(&self, input: &RouteInput) -> Result<Rung>;
    fn route_with_reason(&self, input: &RouteInput) -> Result<(Rung, RouteReason)> {
        Ok((self.route(input)?, RouteReason::policy()))
    }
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

    pub fn usable(&self) -> Vec<Rung> {
        self.usable
            .iter()
            .filter_map(|&i| LADDER.get(i).copied())
            .collect()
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

pub const MIN_OBSERVATIONS: u64 = 20;

pub const EXPLORE_RATE: f64 = 0.05;

pub const DEFAULT_VERIFY_COST: MicroUsd = MicroUsd(2_000);

const TOP_PASS_FLOOR: f64 = 0.05;

const TIE_EPSILON: f64 = 1e-9;

pub fn default_rung_cost(choice: &ModelChoice) -> MicroUsd {
    let tier = |t: Tier| match t {
        Tier::Haiku => 10_000,
        Tier::Sonnet => 50_000,
        Tier::Opus => 100_000,
        Tier::Fable => 300_000,
    };
    MicroUsd(tier(choice.tier) + choice.advisor.map_or(0, tier))
}

pub type Draw = Arc<dyn Fn() -> f64 + Send + Sync>;

pub fn seeded_draw(seed: u64) -> Draw {
    let state = Mutex::new(seed ^ 0x9E37_79B9_7F4A_7C15);
    Arc::new(move || {
        let mut x = state.lock().unwrap_or_else(PoisonError::into_inner);
        if *x == 0 {
            *x = 0x9E37_79B9_7F4A_7C15;
        }
        *x ^= *x << 13;
        *x ^= *x >> 7;
        *x ^= *x << 17;
        (*x >> 11) as f64 / (1u64 << 53) as f64
    })
}

#[derive(Clone)]
pub struct StatsConfig {
    pub min_obs: u64,
    pub explore: f64,
    pub verify_cost: MicroUsd,
    pub default_cost: fn(&ModelChoice) -> MicroUsd,
    pub draw: Draw,
}

impl StatsConfig {
    pub fn new(draw: Draw) -> Self {
        Self {
            min_obs: MIN_OBSERVATIONS,
            explore: EXPLORE_RATE,
            verify_cost: DEFAULT_VERIFY_COST,
            default_cost: default_rung_cost,
            draw,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Agg {
    n: u64,
    passed: u64,
    cost_sum: u64,
}

impl Agg {
    fn add(&mut self, s: &BucketStats) {
        self.n = self.n.saturating_add(s.n);
        self.passed = self.passed.saturating_add(s.passed);
        self.cost_sum = self.cost_sum.saturating_add(s.cost_sum.0);
    }

    fn pass_probability(&self) -> f64 {
        (self.passed as f64 + 1.0) / (self.n as f64 + 2.0)
    }

    fn mean_cost(&self, fallback: MicroUsd) -> f64 {
        if self.n == 0 {
            fallback.0 as f64
        } else {
            self.cost_sum as f64 / self.n as f64
        }
    }
}

struct Pick {
    position: usize,
    cost: f64,
    n: u64,
}

pub struct StatsRouter {
    policy: PolicyRouter,
    usable: Vec<ModelChoice>,
    by_kind: HashMap<(String, u8, RungKey), Agg>,
    pooled: HashMap<(u8, RungKey), Agg>,
    config: StatsConfig,
}

fn key_of(choice: &ModelChoice) -> RungKey {
    RungKey {
        tier: choice.tier,
        effort: choice.effort,
        advisor: choice.advisor,
    }
}

fn clamp_u32(n: u64) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn micro(value: f64) -> MicroUsd {
    MicroUsd(value.max(0.0).round() as u64)
}

impl StatsRouter {
    pub fn new(policy: PolicyRouter, stats: Vec<BucketStats>, config: StatsConfig) -> Self {
        let usable = policy
            .usable()
            .into_iter()
            .filter_map(|r| match r {
                Rung::Model(c) => Some(c),
                Rung::NoLlm => None,
            })
            .collect();
        let mut by_kind: HashMap<(String, u8, RungKey), Agg> = HashMap::new();
        let mut pooled: HashMap<(u8, RungKey), Agg> = HashMap::new();
        for s in &stats {
            by_kind
                .entry((s.kind.clone(), s.complexity, s.rung))
                .or_default()
                .add(s);
            pooled.entry((s.complexity, s.rung)).or_default().add(s);
        }
        Self {
            policy,
            usable,
            by_kind,
            pooled,
            config,
        }
    }

    fn floor(&self, input: &RouteInput) -> Result<usize> {
        if !(input.irreversible || input.risk == Risk::High || input.failed_attempts > 0) {
            return Ok(0);
        }
        let mut floor_input = input.clone();
        floor_input.kb_pattern = false;
        floor_input.irreversible = input.irreversible || input.risk == Risk::High;
        let rung = self.policy.route(&floor_input)?;
        Ok(self
            .usable
            .iter()
            .position(|c| Rung::Model(*c) == rung)
            .unwrap_or(0))
    }

    fn agg(&self, kind: Option<&str>, complexity: u8, choice: &ModelChoice) -> Agg {
        let rung = key_of(choice);
        match kind {
            Some(k) => self.by_kind.get(&(k.to_owned(), complexity, rung)),
            None => self.pooled.get(&(complexity, rung)),
        }
        .copied()
        .unwrap_or_default()
    }

    fn evaluate(&self, kind: Option<&str>, complexity: u8, floor: usize) -> Option<Pick> {
        let aggs: Vec<Agg> = self
            .usable
            .iter()
            .map(|c| self.agg(kind, complexity, c))
            .collect();
        if !aggs.iter().any(|a| a.n >= self.config.min_obs) {
            return None;
        }
        let verify = self.config.verify_cost.0 as f64;
        let mut expected = vec![0.0_f64; self.usable.len()];
        let mut next: Option<f64> = None;
        for (i, (choice, agg)) in self.usable.iter().zip(&aggs).enumerate().rev() {
            let c = agg.mean_cost((self.config.default_cost)(choice));
            let p = agg.pass_probability();
            let e = match next {
                None => c / p.max(TOP_PASS_FLOOR),
                Some(up) => c + (1.0 - p) * (verify + up),
            };
            if let Some(slot) = expected.get_mut(i) {
                *slot = e;
            }
            next = Some(e);
        }
        let mut best: Option<(usize, f64)> = None;
        for (i, agg) in aggs.iter().enumerate().skip(floor) {
            if agg.n < self.config.min_obs {
                continue;
            }
            let e = expected.get(i).copied().unwrap_or(f64::MAX);
            if best.is_none_or(|(_, b)| e < b * (1.0 - TIE_EPSILON)) {
                best = Some((i, e));
            }
        }
        let (position, _) = best?;
        let choice = self.usable.get(position)?;
        let agg = aggs.get(position)?;
        Some(Pick {
            position,
            cost: agg.mean_cost((self.config.default_cost)(choice)),
            n: agg.n,
        })
    }

    fn reason_for(&self, kind: Option<&str>, complexity: u8, position: usize) -> RouteReason {
        let choice = self.usable.get(position);
        let agg = choice.map_or_else(Agg::default, |c| self.agg(kind, complexity, c));
        let fallback = choice.map_or(MicroUsd(0), self.config.default_cost);
        RouteReason {
            source: RouteSource::Explore,
            expected_cost: micro(agg.mean_cost(fallback)),
            n: clamp_u32(agg.n),
        }
    }
}

impl Router for StatsRouter {
    fn route(&self, input: &RouteInput) -> Result<Rung> {
        self.route_with_reason(input).map(|(rung, _)| rung)
    }

    fn route_with_reason(&self, input: &RouteInput) -> Result<(Rung, RouteReason)> {
        let floor = self.floor(input)?;
        let complexity = input.complexity.get();
        let scopes = [
            (Some(input.kind.as_str()), RouteSource::Stats),
            (None, RouteSource::Pooled),
        ];
        for (kind, source) in scopes {
            let Some(pick) = self.evaluate(kind, complexity, floor) else {
                continue;
            };
            let explore_position = pick
                .position
                .checked_sub(1)
                .filter(|&lower| lower >= floor)
                .filter(|_| (self.config.draw)() < self.config.explore);
            if let Some(lower) = explore_position
                && let Some(choice) = self.usable.get(lower)
            {
                let reason = self.reason_for(kind, complexity, lower);
                return Ok((Rung::Model(*choice), reason));
            }
            let choice = self.usable.get(pick.position).ok_or(Error::NoUsableRung)?;
            let reason = RouteReason {
                source,
                expected_cost: micro(pick.cost),
                n: clamp_u32(pick.n),
            };
            return Ok((Rung::Model(*choice), reason));
        }
        let mut effective = input.clone();
        effective.irreversible = input.irreversible || input.risk == Risk::High;
        let rung = self.policy.route(&effective)?;
        let expected = match rung {
            Rung::Model(c) => (self.config.default_cost)(&c),
            Rung::NoLlm => MicroUsd(0),
        };
        Ok((
            rung,
            RouteReason {
                source: RouteSource::Policy,
                expected_cost: expected,
                n: 0,
            },
        ))
    }

    fn escalate(&self, input: &RouteInput, current: Rung) -> Result<Option<Rung>> {
        self.policy.escalate(input, current)
    }
}

fn rank(c: &ModelChoice) -> (Tier, Effort, bool) {
    (c.tier, c.effort, c.advisor.is_some())
}

pub fn floor_rung(usable: &[Rung], hint: &ModelChoice) -> Option<ModelChoice> {
    let models: Vec<ModelChoice> = usable
        .iter()
        .filter_map(|r| match r {
            Rung::Model(c) => Some(*c),
            Rung::NoLlm => None,
        })
        .collect();
    let same: Vec<ModelChoice> = models
        .iter()
        .copied()
        .filter(|c| c.tier == hint.tier)
        .collect();
    let want = (hint.effort, hint.advisor.is_some());
    if let Some(c) = same
        .iter()
        .find(|c| (c.effort, c.advisor.is_some()) >= want)
    {
        return Some(*c);
    }
    if let Some(c) = same
        .iter()
        .rev()
        .find(|c| c.advisor.is_some() == hint.advisor.is_some())
        .or_else(|| same.last())
    {
        return Some(*c);
    }
    models
        .iter()
        .find(|c| c.tier > hint.tier)
        .or_else(|| models.last())
        .copied()
}

pub struct FloorRouter {
    inner: Arc<dyn Router>,
    floor: Option<ModelChoice>,
    nodes: BTreeMap<NodeId, Option<ModelChoice>>,
}

impl FloorRouter {
    pub fn new(inner: Arc<dyn Router>, usable: &[Rung], hint: &ModelChoice) -> Self {
        Self {
            inner,
            floor: floor_rung(usable, hint),
            nodes: BTreeMap::new(),
        }
    }

    pub fn per_node(
        inner: Arc<dyn Router>,
        usable: &[Rung],
        hints: &[(NodeId, ModelChoice)],
    ) -> Self {
        Self {
            inner,
            floor: None,
            nodes: hints
                .iter()
                .map(|(id, hint)| (id.clone(), floor_rung(usable, hint)))
                .collect(),
        }
    }

    pub fn floor(&self) -> Option<ModelChoice> {
        self.floor
    }

    pub fn floor_of(&self, node: Option<&NodeId>) -> Option<ModelChoice> {
        match node.and_then(|n| self.nodes.get(n)) {
            Some(f) => *f,
            None => self.floor,
        }
    }

    pub fn node_floors(&self) -> BTreeMap<NodeId, Option<ModelChoice>> {
        self.nodes.clone()
    }

    fn lift(&self, input: &RouteInput, rung: Rung) -> Rung {
        match (rung, self.floor_of(input.node.as_ref())) {
            (Rung::Model(c), Some(f)) if rank(&c) >= rank(&f) => rung,
            (_, Some(f)) => Rung::Model(f),
            (_, None) => rung,
        }
    }
}

impl Router for FloorRouter {
    fn route(&self, input: &RouteInput) -> Result<Rung> {
        self.inner.route(input).map(|r| self.lift(input, r))
    }

    fn route_with_reason(&self, input: &RouteInput) -> Result<(Rung, RouteReason)> {
        let (rung, reason) = self.inner.route_with_reason(input)?;
        let lifted = self.lift(input, rung);
        if lifted == rung {
            Ok((rung, reason))
        } else {
            Ok((lifted, RouteReason::policy()))
        }
    }

    fn escalate(&self, input: &RouteInput, current: Rung) -> Result<Option<Rung>> {
        Ok(self
            .inner
            .escalate(input, current)?
            .map(|r| self.lift(input, r)))
    }
}

#[cfg(test)]
mod floor_tests {
    use super::*;

    fn all() -> PolicyRouter {
        PolicyRouter::new(|_| true, |_, _| true)
    }

    fn input(complexity: u8) -> RouteInput {
        RouteInput {
            kind: "feature".into(),
            complexity: Complexity::new(complexity).unwrap(),
            risk: Risk::Low,
            irreversible: false,
            kb_pattern: false,
            failed_attempts: 0,
            node: None,
        }
    }

    fn choice(tier: Tier, effort: Effort, advisor: Option<Tier>) -> ModelChoice {
        ModelChoice {
            tier,
            effort,
            advisor,
        }
    }

    #[test]
    fn floor_picks_the_cheapest_rung_of_the_card_tier_at_or_above_its_effort() {
        let usable = all().usable();
        let f = |t, e, a| floor_rung(&usable, &choice(t, e, a));
        assert_eq!(
            f(Tier::Haiku, Effort::Low, None),
            Some(choice(Tier::Haiku, Effort::Low, None))
        );
        assert_eq!(
            f(Tier::Haiku, Effort::Max, None),
            Some(choice(Tier::Haiku, Effort::High, None))
        );
        assert_eq!(
            f(Tier::Sonnet, Effort::High, None),
            Some(choice(Tier::Sonnet, Effort::Medium, None))
        );
        assert_eq!(
            f(Tier::Sonnet, Effort::Medium, Some(Tier::Opus)),
            Some(choice(Tier::Sonnet, Effort::Medium, Some(Tier::Opus)))
        );
        assert_eq!(
            f(Tier::Opus, Effort::Xhigh, None),
            Some(choice(Tier::Opus, Effort::High, None))
        );
        let no_fable = PolicyRouter::new(|m| m != model_id(Tier::Fable), |_, _| true).usable();
        assert_eq!(
            floor_rung(&no_fable, &choice(Tier::Fable, Effort::High, None)),
            Some(choice(Tier::Opus, Effort::High, None))
        );
    }

    #[test]
    fn per_node_floors_lift_only_their_own_node() {
        let usable = all().usable();
        let a = NodeId::new("T-0001").unwrap();
        let b = NodeId::new("T-0002").unwrap();
        let r = FloorRouter::per_node(
            Arc::new(all()),
            &usable,
            &[(a.clone(), choice(Tier::Opus, Effort::High, None))],
        );
        assert_eq!(r.floor(), None);
        assert_eq!(
            r.floor_of(Some(&a)),
            Some(choice(Tier::Opus, Effort::High, None))
        );
        assert_eq!(r.floor_of(Some(&b)), None);
        let mut on_a = input(1);
        on_a.node = Some(a);
        assert_eq!(
            r.route(&on_a).ok(),
            Some(Rung::Model(choice(Tier::Opus, Effort::High, None)))
        );
        let mut on_b = input(1);
        on_b.node = Some(b);
        assert_eq!(
            r.route(&on_b).ok(),
            Some(Rung::Model(choice(Tier::Haiku, Effort::Low, None)))
        );
        assert_eq!(r.route(&input(1)).ok(), r.route(&on_b).ok());
    }

    #[test]
    fn floor_router_lifts_low_routes_and_keeps_higher_ones() {
        let usable = all().usable();
        let r = FloorRouter::new(
            Arc::new(all()),
            &usable,
            &choice(Tier::Sonnet, Effort::Medium, None),
        );
        let (rung, reason) = r.route_with_reason(&input(1)).unwrap();
        assert_eq!(
            rung,
            Rung::Model(choice(Tier::Sonnet, Effort::Medium, None))
        );
        assert_eq!(reason.source, RouteSource::Policy);
        assert_eq!(
            r.route(&input(5)).ok(),
            Some(Rung::Model(choice(Tier::Opus, Effort::High, None)))
        );
        assert_eq!(
            r.escalate(&input(1), rung).ok().flatten(),
            Some(Rung::Model(choice(
                Tier::Sonnet,
                Effort::Medium,
                Some(Tier::Opus)
            )))
        );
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
            node: None,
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

    fn bucket(
        kind: &str,
        complexity: u8,
        rung: Rung,
        n: u64,
        passed: u64,
        cost_sum: u64,
    ) -> BucketStats {
        let Rung::Model(c) = rung else {
            panic!("NoLlm bucket")
        };
        BucketStats {
            kind: kind.into(),
            complexity,
            rung: key_of(&c),
            n,
            passed,
            cost_sum: MicroUsd(cost_sum),
        }
    }

    const HAIKU_LOW: Rung = m(Tier::Haiku, Effort::Low, None);
    const HAIKU_HIGH: Rung = m(Tier::Haiku, Effort::High, None);
    const SONNET_MEDIUM: Rung = m(Tier::Sonnet, Effort::Medium, None);
    const OPUS_MEDIUM: Rung = m(Tier::Opus, Effort::Medium, None);
    const OPUS_HIGH: Rung = m(Tier::Opus, Effort::High, None);

    fn constant(value: f64) -> StatsConfig {
        StatsConfig::new(Arc::new(move || value))
    }

    fn stats_router(stats: Vec<BucketStats>, draw: f64) -> StatsRouter {
        StatsRouter::new(all(), stats, constant(draw))
    }

    #[test]
    fn below_min_observations_routes_by_policy() {
        let thin = vec![bucket("agent", 3, HAIKU_HIGH, 19, 19, 57_000)];
        let r = stats_router(thin, 0.99);
        let (rung, reason) = r.route_with_reason(&input(3)).unwrap();
        assert_eq!(rung, all().route(&input(3)).unwrap());
        assert_eq!(reason.source, RouteSource::Policy);
        assert_eq!(reason.n, 0);
        assert_eq!(reason.expected_cost, MicroUsd(50_000));
        let none = stats_router(Vec::new(), 0.0);
        assert_eq!(none.route(&input(1)).unwrap(), HAIKU_LOW);
    }

    #[test]
    fn cheap_rung_with_high_pass_rate_beats_the_policy_start() {
        let r = stats_router(
            vec![
                bucket("agent", 3, HAIKU_HIGH, 20, 20, 60_000),
                bucket("agent", 3, SONNET_MEDIUM, 20, 20, 1_000_000),
            ],
            0.99,
        );
        let (rung, reason) = r.route_with_reason(&input(3)).unwrap();
        assert_eq!(rung, HAIKU_HIGH);
        assert_eq!(
            (reason.source, reason.n, reason.expected_cost),
            (RouteSource::Stats, 20, MicroUsd(3_000))
        );
    }

    #[test]
    fn unreliable_cheap_rung_loses_to_an_expensive_reliable_one() {
        let r = stats_router(
            vec![
                bucket("agent", 3, HAIKU_HIGH, 20, 2, 60_000),
                bucket("agent", 3, SONNET_MEDIUM, 20, 20, 1_000_000),
            ],
            0.99,
        );
        assert_eq!(r.route(&input(3)).unwrap(), SONNET_MEDIUM);
    }

    #[test]
    fn exploration_routes_one_rung_lower_at_the_draw() {
        let data = vec![bucket("agent", 3, HAIKU_HIGH, 20, 20, 60_000)];
        let r = stats_router(data.clone(), 0.0);
        let (rung, reason) = r.route_with_reason(&input(3)).unwrap();
        assert_eq!(rung, HAIKU_LOW);
        assert_eq!(reason.source, RouteSource::Explore);
        assert_eq!(reason.n, 0);
        assert_eq!(reason.expected_cost, MicroUsd(10_000));
        let calm = stats_router(data, 0.05);
        assert_eq!(calm.route(&input(3)).unwrap(), HAIKU_HIGH);
        let bottom = stats_router(vec![bucket("agent", 3, HAIKU_LOW, 20, 20, 60_000)], 0.0);
        let (rung, reason) = bottom.route_with_reason(&input(3)).unwrap();
        assert_eq!((rung, reason.source), (HAIKU_LOW, RouteSource::Stats));
    }

    #[test]
    fn seeded_draw_is_deterministic_and_in_unit_range() {
        let (a, b) = (seeded_draw(7), seeded_draw(7));
        let first: Vec<f64> = (0..50).map(|_| a()).collect();
        let second: Vec<f64> = (0..50).map(|_| b()).collect();
        assert_eq!(first, second);
        assert!(first.iter().all(|v| (0.0..1.0).contains(v)));
        assert!(first.windows(2).any(|w| w[0] != w[1]));
        assert!(seeded_draw(0)() < 1.0);
    }

    #[test]
    fn irreversible_floor_is_never_undercut() {
        let mut i = input(3);
        i.irreversible = true;
        let cheap = stats_router(vec![bucket("agent", 3, HAIKU_HIGH, 20, 20, 60_000)], 0.99);
        let (rung, reason) = cheap.route_with_reason(&i).unwrap();
        assert_eq!((rung, reason.source), (OPUS_MEDIUM, RouteSource::Policy));
        let at_floor = stats_router(
            vec![bucket("agent", 3, OPUS_MEDIUM, 20, 20, 2_000_000)],
            0.0,
        );
        let (rung, reason) = at_floor.route_with_reason(&i).unwrap();
        assert_eq!((rung, reason.source), (OPUS_MEDIUM, RouteSource::Stats));
        let mut high = input(3);
        high.risk = Risk::High;
        assert_eq!(cheap.route(&high).unwrap(), OPUS_MEDIUM);
    }

    #[test]
    fn pooled_bucket_covers_a_thin_kind() {
        let other = vec![bucket("other", 3, HAIKU_HIGH, 20, 20, 60_000)];
        let r = stats_router(other, 0.99);
        let (rung, reason) = r.route_with_reason(&input(3)).unwrap();
        assert_eq!(
            (rung, reason.source, reason.n),
            (HAIKU_HIGH, RouteSource::Pooled, 20)
        );
        let (rung, reason) = r.route_with_reason(&input(2)).unwrap();
        assert_eq!((rung, reason.source), (HAIKU_HIGH, RouteSource::Policy));
        let mixed = stats_router(
            vec![
                bucket("other", 3, HAIKU_HIGH, 12, 12, 36_000),
                bucket("agent", 3, HAIKU_HIGH, 8, 8, 24_000),
            ],
            0.99,
        );
        let (_, reason) = mixed.route_with_reason(&input(3)).unwrap();
        assert_eq!((reason.source, reason.n), (RouteSource::Pooled, 20));
        let both = stats_router(
            vec![
                bucket("other", 3, HAIKU_HIGH, 20, 20, 60_000),
                bucket("agent", 3, SONNET_MEDIUM, 20, 20, 1_000_000),
            ],
            0.99,
        );
        let (rung, reason) = both.route_with_reason(&input(3)).unwrap();
        assert_eq!((rung, reason.source), (SONNET_MEDIUM, RouteSource::Stats));
    }

    #[test]
    fn equal_expected_cost_picks_the_cheaper_rung() {
        let only_opus = PolicyRouter::new(|id| id == "claude-opus-5-5", |_, _| false);
        let mut config = constant(0.99);
        config.verify_cost = MicroUsd(0);
        let r = StatsRouter::new(
            only_opus,
            vec![
                bucket("agent", 5, OPUS_MEDIUM, 20, 10, 22_000),
                bucket("agent", 5, OPUS_HIGH, 20, 20, 42_000),
            ],
            config,
        );
        assert_eq!(r.route(&input(5)).unwrap(), OPUS_MEDIUM);
    }

    #[test]
    fn stats_router_escalates_like_the_policy() {
        let r = stats_router(Vec::new(), 0.99);
        let i = input(3);
        assert_eq!(
            r.escalate(&i, SONNET_MEDIUM).unwrap(),
            all().escalate(&i, SONNET_MEDIUM).unwrap()
        );
        let none = StatsRouter::new(
            PolicyRouter::new(|_| false, |_, _| true),
            Vec::new(),
            constant(0.5),
        );
        assert!(matches!(none.route(&i), Err(Error::NoUsableRung)));
    }
}
