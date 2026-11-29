//! Task nodes and the task graph produced by the planner.

use crate::{Budget, NodeId, RequestId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Planner-assigned difficulty, 1 (mechanical) ..= 5 (architecture/security). Picks the starting
/// rung of the routing ladder. Invariant: always within 1..=5.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub struct Complexity(u8);

impl Complexity {
    /// Creates a complexity; fails outside 1..=5.
    pub fn new(value: u8) -> crate::Result<Self> {
        if (1..=5).contains(&value) {
            Ok(Self(value))
        } else {
            Err(crate::Error::InvalidComplexity(value))
        }
    }

    /// The numeric value.
    pub fn get(self) -> u8 {
        self.0
    }
}

impl TryFrom<u8> for Complexity {
    type Error = crate::Error;
    fn try_from(value: u8) -> crate::Result<Self> {
        Self::new(value)
    }
}

impl From<Complexity> for u8 {
    fn from(c: Complexity) -> u8 {
        c.0
    }
}

/// Blast radius of a node. Invariant: `High` nodes get an Opus judge in verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Risk {
    /// Local, easily reverted.
    Low,
    /// Touches shared code or public API.
    Medium,
    /// Irreversible operations, security, unsafe, distributed consistency.
    High,
}

/// Files a node may read and write, as repo-relative globs. Invariant: nodes that may run in
/// parallel have non-overlapping `write` sets (checked by the planner).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scope {
    /// Globs the context assembler may load.
    pub read: Vec<String>,
    /// Globs the executor may modify.
    pub write: Vec<String>,
}

/// Lifecycle of a node. Invariant: `Passed` and `Blocked` are terminal for an attempt chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeStatus {
    /// Waiting for dependencies.
    Pending,
    /// Dependencies passed; can be scheduled.
    Ready,
    /// An attempt is executing.
    Running,
    /// An attempt is being verified.
    Verifying,
    /// Verified.
    Passed,
    /// Escalation exhausted; returned to the planner.
    Blocked,
}

/// One independently verifiable unit of work: one conversation on one model per attempt.
/// Invariant: `acceptance` and `verify` are non-empty; `deps` reference nodes of the same graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskNode {
    /// Node id.
    pub id: NodeId,
    /// Short title.
    pub title: String,
    /// Node kind, used to bucket routing statistics.
    pub kind: String,
    /// What must be true when the node is done.
    pub goal: String,
    /// Checkable acceptance criteria (1..=5).
    pub acceptance: Vec<String>,
    /// Read/write scope.
    pub scope: Scope,
    /// Nodes that must pass first.
    pub deps: Vec<NodeId>,
    /// Difficulty.
    pub complexity: Complexity,
    /// Blast radius.
    pub risk: Risk,
    /// Commands that must all exit 0.
    pub verify: Vec<String>,
    /// KB entry ids the context assembler must include.
    pub kb_refs: Vec<String>,
    /// Ceilings for this node.
    pub budget: Budget,
}

/// The planner's decomposition of one request. Invariant (after aos-planner validation):
/// node ids are unique, deps resolve inside the graph, and the dependency relation is acyclic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskGraph {
    /// Request this graph serves.
    pub request: RequestId,
    /// Nodes, in planner order.
    pub nodes: Vec<TaskNode>,
}

impl TaskGraph {
    /// Nodes not in `done` whose dependencies are all in `done`.
    pub fn ready<'a>(&'a self, done: &BTreeSet<NodeId>) -> Vec<&'a TaskNode> {
        self.nodes
            .iter()
            .filter(|n| !done.contains(&n.id) && n.deps.iter().all(|d| done.contains(d)))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str, deps: &[&str]) -> TaskNode {
        TaskNode {
            id: NodeId::new(id).unwrap(),
            title: id.into(),
            kind: "test".into(),
            goal: "g".into(),
            acceptance: vec!["a".into()],
            scope: Scope::default(),
            deps: deps.iter().map(|d| NodeId::new(*d).unwrap()).collect(),
            complexity: Complexity::new(1).unwrap(),
            risk: Risk::Low,
            verify: vec!["true".into()],
            kb_refs: vec![],
            budget: Budget::default(),
        }
    }

    #[test]
    fn ready_respects_deps() {
        let g = TaskGraph {
            request: RequestId::new("r").unwrap(),
            nodes: vec![node("a", &[]), node("b", &["a"]), node("c", &["a", "b"])],
        };
        let mut done = BTreeSet::new();
        let ids = |v: Vec<&TaskNode>| v.iter().map(|n| n.id.to_string()).collect::<Vec<_>>();
        assert_eq!(ids(g.ready(&done)), ["a"]);
        done.insert(NodeId::new("a").unwrap());
        assert_eq!(ids(g.ready(&done)), ["b"]);
    }

    #[test]
    fn complexity_bounds() {
        assert!(Complexity::new(0).is_err());
        assert!(Complexity::new(6).is_err());
        assert!(serde_json::from_str::<Complexity>("7").is_err());
        assert_eq!(serde_json::from_str::<Complexity>("3").unwrap().get(), 3);
    }
}
