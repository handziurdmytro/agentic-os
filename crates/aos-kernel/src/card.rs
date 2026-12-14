use std::collections::{BTreeMap, BTreeSet};

use aos_core::{
    Budget, Complexity, Effort, ModelChoice, NodeId, RequestId, Risk, Scope, TaskGraph, TaskNode,
    Tier,
};
use serde::{Deserialize, Serialize};

use crate::{Error, Result};

pub const BOOKKEEPING_WRITE: [&str; 2] = ["tasks/**", "kb/**"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardScope {
    pub read: Vec<String>,
    pub write: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardAttempt {
    pub n: u32,
    pub tier: Tier,
    pub effort: Effort,
    pub advisor: bool,
    pub result: String,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report: Option<String>,
    pub date: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskCard {
    pub id: String,
    pub title: String,
    pub status: String,
    pub milestone: String,
    pub kind: String,
    pub goal: String,
    pub why: String,
    pub acceptance: Vec<String>,
    pub scope: CardScope,
    pub deps: Vec<String>,
    pub complexity: u8,
    pub risk: Risk,
    pub tier: Tier,
    pub effort: Effort,
    pub advisor: bool,
    pub context_budget_tokens: u64,
    pub kb_refs: Vec<String>,
    pub verify: Vec<String>,
    pub attempts: Vec<CardAttempt>,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

pub fn card_node(card: &TaskCard) -> Result<TaskNode> {
    let id = NodeId::new(card.id.as_str()).map_err(|e| Error::Card(e.to_string()))?;
    let complexity =
        Complexity::new(card.complexity).map_err(|e| Error::Card(format!("{}: {e}", card.id)))?;
    let mut write = card.scope.write.clone();
    for extra in BOOKKEEPING_WRITE {
        if !write.iter().any(|w| w == extra) {
            write.push(extra.to_owned());
        }
    }
    Ok(TaskNode {
        id,
        title: card.title.clone(),
        kind: card.kind.clone(),
        goal: format!("{}\n\nWhy: {}", card.goal.trim(), card.why.trim()),
        acceptance: card.acceptance.clone(),
        scope: Scope {
            read: card.scope.read.clone(),
            write,
        },
        deps: Vec::new(),
        complexity,
        risk: card.risk,
        verify: card.verify.clone(),
        kb_refs: card.kb_refs.clone(),
        budget: Budget {
            max_context_tokens: Some(card.context_budget_tokens),
            ..Budget::default()
        },
    })
}

pub fn card_graph(card: &TaskCard, request: RequestId) -> Result<TaskGraph> {
    Ok(TaskGraph {
        request,
        nodes: vec![card_node(card)?],
    })
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BacklogFilter {
    pub milestone: Option<String>,
    pub cards: Vec<String>,
    pub max_cards: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedCard {
    pub id: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Backlog {
    pub order: Vec<TaskCard>,
    pub skipped: Vec<SkippedCard>,
}

impl Backlog {
    pub fn ids(&self) -> Vec<&str> {
        self.order.iter().map(|c| c.id.as_str()).collect()
    }

    pub fn deps_inside(&self, card: &TaskCard) -> Vec<String> {
        let ids = self.ids();
        card.deps
            .iter()
            .filter(|d| ids.contains(&d.as_str()))
            .cloned()
            .collect()
    }

    pub fn waves(&self) -> Vec<Vec<String>> {
        let mut level: BTreeMap<&str, usize> = BTreeMap::new();
        for c in &self.order {
            let l = self
                .deps_inside(c)
                .iter()
                .filter_map(|d| level.get(d.as_str()))
                .map(|l| l + 1)
                .max()
                .unwrap_or(0);
            level.insert(c.id.as_str(), l);
        }
        let mut waves: Vec<Vec<String>> = Vec::new();
        for c in &self.order {
            let l = level.get(c.id.as_str()).copied().unwrap_or(0);
            while waves.len() <= l {
                waves.push(Vec::new());
            }
            waves[l].push(c.id.clone());
        }
        waves
    }
}

fn skip(skipped: &mut Vec<SkippedCard>, id: &str, reason: String) {
    skipped.push(SkippedCard {
        id: id.to_owned(),
        reason,
    });
}

pub fn select_backlog(all: &[TaskCard], filter: &BacklogFilter) -> Result<Backlog> {
    let by_id: BTreeMap<&str, &TaskCard> = all.iter().map(|c| (c.id.as_str(), c)).collect();
    for id in &filter.cards {
        if !by_id.contains_key(id.as_str()) {
            return Err(Error::Card(format!("unknown card {id}")));
        }
    }
    let mut skipped: Vec<SkippedCard> = Vec::new();
    let mut selected: BTreeSet<&str> = BTreeSet::new();
    for c in by_id.values() {
        let listed = filter.cards.is_empty() || filter.cards.iter().any(|id| id == &c.id);
        let in_milestone = filter.milestone.as_ref().is_none_or(|m| m == &c.milestone);
        if !listed || !in_milestone {
            continue;
        }
        if c.status != "todo" {
            if !filter.cards.is_empty() {
                skip(
                    &mut skipped,
                    &c.id,
                    format!("status {}, not todo", c.status),
                );
            }
            continue;
        }
        for d in &c.deps {
            if !by_id.contains_key(d.as_str()) {
                return Err(Error::Card(format!("card {}: unknown dep {d}", c.id)));
            }
        }
        selected.insert(c.id.as_str());
    }
    loop {
        let mut dropped: Vec<(&str, String)> = Vec::new();
        for id in &selected {
            let Some(card) = by_id.get(id) else {
                continue;
            };
            let blocking = card.deps.iter().find_map(|d| {
                let status = by_id
                    .get(d.as_str())
                    .map_or("missing", |c| c.status.as_str());
                if status == "done" || selected.contains(d.as_str()) {
                    None
                } else if skipped.iter().any(|s| &s.id == d) {
                    Some(format!("dep {d} is skipped"))
                } else {
                    Some(format!("dep {d} is {status} and not selected"))
                }
            });
            if let Some(reason) = blocking {
                dropped.push((id, reason));
            }
        }
        if dropped.is_empty() {
            break;
        }
        for (id, reason) in dropped {
            selected.remove(id);
            skip(&mut skipped, id, reason);
        }
    }
    let mut order: Vec<TaskCard> = Vec::new();
    let mut placed: BTreeSet<&str> = BTreeSet::new();
    while placed.len() < selected.len() {
        let next = selected.iter().copied().find(|id| {
            !placed.contains(id)
                && by_id.get(id).is_some_and(|c| {
                    c.deps
                        .iter()
                        .all(|d| !selected.contains(d.as_str()) || placed.contains(d.as_str()))
                })
        });
        let Some(id) = next else {
            let rest: Vec<&str> = selected
                .iter()
                .copied()
                .filter(|id| !placed.contains(id))
                .collect();
            return Err(Error::Card(format!(
                "dependency cycle among: {}",
                rest.join(" ")
            )));
        };
        placed.insert(id);
        if let Some(c) = by_id.get(id) {
            order.push((*c).clone());
        }
    }
    if let Some(max) = filter.max_cards
        && order.len() > max
    {
        for c in order.split_off(max) {
            skip(&mut skipped, &c.id, format!("over --max-cards {max}"));
        }
    }
    skipped.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(Backlog { order, skipped })
}

pub fn backlog_graph(backlog: &Backlog, request: RequestId) -> Result<TaskGraph> {
    let mut nodes = Vec::with_capacity(backlog.order.len());
    for card in &backlog.order {
        let mut node = card_node(card)?;
        for d in backlog.deps_inside(card) {
            node.deps
                .push(NodeId::new(d.as_str()).map_err(|e| Error::Card(e.to_string()))?);
        }
        nodes.push(node);
    }
    Ok(TaskGraph { request, nodes })
}

pub fn backlog_request_text(backlog: &Backlog) -> String {
    format!(
        "Backlog of {n} task card(s) from tasks/: {ids}. Each node is one card (tasks/<node id>.json).\n\
         This repository's own rules apply: follow its agent instruction files and path-scoped rules \
         as given in the context, and its knowledge base under kb/. \
         Do not edit any tasks/*.json, do not write tasks/reports/ and do not commit: \
         AOS records the attempts, the status, the report and the routing row of every card itself. \
         Do not write under kb/ either; facts worth keeping go into your final message.",
        n = backlog.order.len(),
        ids = backlog.ids().join(", ")
    )
}

pub fn card_request_text(card: &TaskCard) -> String {
    format!(
        "Task card {id} (tasks/{id}.json, milestone {m}): {title}\n\
         This repository's own rules apply: follow its agent instruction files and path-scoped rules \
         as given in the context, and its knowledge base under kb/. \
         Do not edit tasks/{id}.json, do not write tasks/reports/{id}.md and do not commit: \
         AOS records the attempts, the status, the report and the routing row itself. \
         Facts worth keeping go into your final message, not into kb/.",
        id = card.id,
        m = card.milestone,
        title = card.title
    )
}

pub fn card_floor(card: &TaskCard) -> ModelChoice {
    ModelChoice {
        tier: card.tier,
        effort: card.effort,
        advisor: card.advisor.then_some(Tier::Opus),
    }
}

pub fn tier_of_model(model: &str) -> Option<Tier> {
    let m = model.to_ascii_lowercase();
    [
        ("haiku", Tier::Haiku),
        ("sonnet", Tier::Sonnet),
        ("opus", Tier::Opus),
        ("fable", Tier::Fable),
    ]
    .into_iter()
    .find(|(name, _)| m.contains(name))
    .map(|(_, t)| t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn card_json() -> serde_json::Value {
        json!({
            "id": "T-0042",
            "title": "Add the widget",
            "status": "todo",
            "milestone": "M8",
            "kind": "feature",
            "goal": "Add a widget to the crate.",
            "why": "Users need widgets.",
            "acceptance": ["cargo test -p w passes"],
            "scope": {"read": ["crates/w/**"], "write": ["crates/w/src/**", "kb/**"]},
            "deps": ["T-0041"],
            "complexity": 3,
            "risk": "medium",
            "tier": "sonnet",
            "effort": "high",
            "advisor": false,
            "context_budget_tokens": 30000,
            "kb_refs": ["aos-kernel"],
            "verify": ["cargo test -p w", "test -f crates/w/src/widget.rs"],
            "attempts": [{"n": 1, "tier": "haiku", "effort": "low", "advisor": false,
                          "result": "fail", "reason": "tests failed", "date": "2026-12-01"}],
            "future_field": {"x": 1}
        })
    }

    #[test]
    fn card_maps_to_a_node_with_bookkeeping_scope_budget_and_verify() {
        let card: TaskCard = serde_json::from_value(card_json()).unwrap();
        let node = card_node(&card).unwrap();
        assert_eq!(node.id.as_str(), "T-0042");
        assert_eq!(node.title, "Add the widget");
        assert_eq!(node.kind, "feature");
        assert_eq!(
            node.goal,
            "Add a widget to the crate.\n\nWhy: Users need widgets."
        );
        assert_eq!(node.acceptance, ["cargo test -p w passes"]);
        assert_eq!(node.scope.read, ["crates/w/**"]);
        assert_eq!(node.scope.write, ["crates/w/src/**", "kb/**", "tasks/**"]);
        assert!(node.deps.is_empty());
        assert_eq!(node.complexity.get(), 3);
        assert_eq!(node.risk, Risk::Medium);
        assert_eq!(
            node.verify,
            ["cargo test -p w", "test -f crates/w/src/widget.rs"]
        );
        assert_eq!(node.kb_refs, ["aos-kernel"]);
        assert_eq!(node.budget.max_context_tokens, Some(30000));
        assert_eq!(node.budget.max_cost, None);
        let graph = card_graph(&card, RequestId::new("req-c").unwrap()).unwrap();
        assert_eq!(graph.nodes.len(), 1);
        assert_eq!(graph.request.as_str(), "req-c");
    }

    #[test]
    fn complexity_maps_one_to_one_and_out_of_range_is_a_card_error() {
        for c in 1..=5u8 {
            let mut v = card_json();
            v["complexity"] = json!(c);
            let card: TaskCard = serde_json::from_value(v).unwrap();
            assert_eq!(card_node(&card).unwrap().complexity.get(), c);
        }
        let mut v = card_json();
        v["complexity"] = json!(6);
        let card: TaskCard = serde_json::from_value(v).unwrap();
        assert!(matches!(card_node(&card), Err(Error::Card(_))));
    }

    #[test]
    fn unknown_fields_are_kept_and_writes_follow_schema_order() {
        let card: TaskCard = serde_json::from_value(card_json()).unwrap();
        assert_eq!(card.extra.get("future_field"), Some(&json!({"x": 1})));
        let text = serde_json::to_string(&card).unwrap();
        let keys = [
            "\"id\"",
            "\"title\"",
            "\"status\"",
            "\"milestone\"",
            "\"kind\"",
            "\"goal\"",
            "\"why\"",
            "\"acceptance\"",
            "\"scope\"",
            "\"deps\"",
            "\"complexity\"",
            "\"risk\"",
            "\"tier\"",
            "\"effort\"",
            "\"advisor\"",
            "\"context_budget_tokens\"",
            "\"kb_refs\"",
            "\"verify\"",
            "\"attempts\"",
            "\"future_field\"",
        ];
        let at: Vec<usize> = keys.iter().map(|k| text.find(k).unwrap()).collect();
        assert!(at.windows(2).all(|w| w[0] < w[1]), "{text}");
        assert!(!text.contains("\"report\""), "{text}");
    }

    #[test]
    fn request_text_names_the_card_and_the_repository_rules() {
        let card: TaskCard = serde_json::from_value(card_json()).unwrap();
        let t = card_request_text(&card);
        assert!(t.contains("Task card T-0042"), "{t}");
        assert!(t.contains("tasks/T-0042.json"), "{t}");
        assert!(t.contains("repository's own rules apply"), "{t}");
        assert!(t.contains("do not commit"), "{t}");
    }

    fn mk(id: &str, status: &str, milestone: &str, deps: &[&str]) -> TaskCard {
        let mut v = card_json();
        v["id"] = json!(id);
        v["status"] = json!(status);
        v["milestone"] = json!(milestone);
        v["deps"] = json!(deps);
        serde_json::from_value(v).unwrap()
    }

    fn ids(b: &Backlog) -> Vec<&str> {
        b.ids()
    }

    fn skipped(b: &Backlog) -> Vec<(&str, &str)> {
        b.skipped
            .iter()
            .map(|s| (s.id.as_str(), s.reason.as_str()))
            .collect()
    }

    #[test]
    fn backlog_selects_todo_cards_by_milestone_list_and_max_in_dependency_order() {
        let all = vec![
            mk("T-0001", "done", "M7", &[]),
            mk("T-0002", "todo", "M8", &["T-0003"]),
            mk("T-0003", "todo", "M8", &["T-0001"]),
            mk("T-0004", "todo", "M9", &[]),
            mk("T-0005", "blocked", "M8", &[]),
            mk("T-0006", "todo", "M8", &[]),
        ];
        let every = select_backlog(&all, &BacklogFilter::default()).unwrap();
        assert_eq!(ids(&every), ["T-0003", "T-0002", "T-0004", "T-0006"]);
        assert!(every.skipped.is_empty());
        assert_eq!(
            every.waves(),
            [vec!["T-0003", "T-0004", "T-0006"], vec!["T-0002"]]
        );
        let m8 = BacklogFilter {
            milestone: Some("M8".into()),
            ..BacklogFilter::default()
        };
        let b = select_backlog(&all, &m8).unwrap();
        assert_eq!(ids(&b), ["T-0003", "T-0002", "T-0006"]);
        let listed = BacklogFilter {
            cards: vec!["T-0002".into(), "T-0006".into(), "T-0001".into()],
            ..BacklogFilter::default()
        };
        let b = select_backlog(&all, &listed).unwrap();
        assert_eq!(ids(&b), ["T-0006"]);
        assert_eq!(
            skipped(&b),
            [
                ("T-0001", "status done, not todo"),
                ("T-0002", "dep T-0003 is todo and not selected")
            ]
        );
        let max = BacklogFilter {
            max_cards: Some(2),
            ..BacklogFilter::default()
        };
        let b = select_backlog(&all, &max).unwrap();
        assert_eq!(ids(&b), ["T-0003", "T-0002"]);
        assert_eq!(
            skipped(&b),
            [
                ("T-0004", "over --max-cards 2"),
                ("T-0006", "over --max-cards 2")
            ]
        );
        let unknown = BacklogFilter {
            cards: vec!["T-0099".into()],
            ..BacklogFilter::default()
        };
        assert!(
            matches!(select_backlog(&all, &unknown), Err(Error::Card(e)) if e.contains("unknown card T-0099"))
        );
    }

    #[test]
    fn backlog_deps_outside_the_selection_skip_and_cascade() {
        let all = vec![
            mk("T-0001", "blocked", "M8", &[]),
            mk("T-0002", "todo", "M8", &["T-0001"]),
            mk("T-0003", "todo", "M8", &["T-0002"]),
            mk("T-0004", "todo", "M8", &["T-0005"]),
            mk("T-0005", "done", "M8", &[]),
        ];
        let b = select_backlog(&all, &BacklogFilter::default()).unwrap();
        assert_eq!(ids(&b), ["T-0004"]);
        assert_eq!(
            skipped(&b),
            [
                ("T-0002", "dep T-0001 is blocked and not selected"),
                ("T-0003", "dep T-0002 is skipped")
            ]
        );
        let graph = backlog_graph(&b, RequestId::new("r").unwrap()).unwrap();
        assert!(
            graph.nodes[0].deps.is_empty(),
            "done deps are not graph edges"
        );
    }

    #[test]
    fn backlog_cycles_and_unknown_deps_are_errors() {
        let cyc = vec![
            mk("T-0001", "todo", "M8", &["T-0002"]),
            mk("T-0002", "todo", "M8", &["T-0001"]),
            mk("T-0003", "todo", "M8", &[]),
        ];
        let e = select_backlog(&cyc, &BacklogFilter::default()).unwrap_err();
        assert!(
            e.to_string()
                .contains("dependency cycle among: T-0001 T-0002"),
            "{e}"
        );
        let unknown = vec![mk("T-0001", "todo", "M8", &["T-0042"])];
        let e = select_backlog(&unknown, &BacklogFilter::default()).unwrap_err();
        assert!(e.to_string().contains("unknown dep T-0042"), "{e}");
    }

    #[test]
    fn backlog_graph_keeps_inner_deps_and_bookkeeping_globs_are_lane_shared() {
        let mut a = mk("T-0001", "todo", "M8", &[]);
        a.scope.write = vec!["a.txt".into()];
        let mut b = mk("T-0002", "todo", "M8", &[]);
        b.scope.write = vec!["b.txt".into()];
        let c = mk("T-0003", "todo", "M8", &["T-0001"]);
        let backlog = select_backlog(&[a, b, c], &BacklogFilter::default()).unwrap();
        let graph = backlog_graph(&backlog, RequestId::new("r").unwrap()).unwrap();
        let ids: Vec<&str> = graph.nodes.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(ids, ["T-0001", "T-0002", "T-0003"]);
        assert_eq!(graph.nodes[2].deps, [NodeId::new("T-0001").unwrap()]);
        let (wa, wb) = (&graph.nodes[0].scope.write, &graph.nodes[1].scope.write);
        assert!(crate::scopes_may_overlap(wa, wb));
        let shared: Vec<String> = BOOKKEEPING_WRITE.iter().map(|s| (*s).to_owned()).collect();
        let (la, lb) = (
            crate::lane_write(wa, &shared),
            crate::lane_write(wb, &shared),
        );
        assert_eq!(la, ["a.txt"]);
        assert!(!crate::scopes_may_overlap(&la, &lb));
        let t = backlog_request_text(&backlog);
        assert!(t.contains("T-0001, T-0002, T-0003"), "{t}");
        assert!(t.contains("do not commit"), "{t}");
    }

    #[test]
    fn floor_and_model_tiers() {
        let card: TaskCard = serde_json::from_value(card_json()).unwrap();
        assert_eq!(
            card_floor(&card),
            ModelChoice {
                tier: Tier::Sonnet,
                effort: Effort::High,
                advisor: None
            }
        );
        assert_eq!(tier_of_model("claude-haiku-5-5"), Some(Tier::Haiku));
        assert_eq!(tier_of_model("claude-sonnet-5-5"), Some(Tier::Sonnet));
        assert_eq!(tier_of_model("claude-opus-5-5"), Some(Tier::Opus));
        assert_eq!(tier_of_model("claude-fable-5-2"), Some(Tier::Fable));
        assert_eq!(tier_of_model("gpt-x"), None);
    }
}
