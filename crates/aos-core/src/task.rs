use crate::{Budget, NodeId, RequestId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub struct Complexity(u8);

impl Complexity {
    pub fn new(value: u8) -> crate::Result<Self> {
        if (1..=5).contains(&value) {
            Ok(Self(value))
        } else {
            Err(crate::Error::InvalidComplexity(value))
        }
    }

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Risk {
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scope {
    pub read: Vec<String>,
    pub write: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeStatus {
    Pending,
    Ready,
    Running,
    Verifying,
    Passed,
    Blocked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskNode {
    pub id: NodeId,
    pub title: String,
    pub kind: String,
    pub goal: String,
    pub acceptance: Vec<String>,
    pub scope: Scope,
    pub deps: Vec<NodeId>,
    pub complexity: Complexity,
    pub risk: Risk,
    pub verify: Vec<String>,
    pub kb_refs: Vec<String>,
    pub budget: Budget,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskGraph {
    pub request: RequestId,
    pub nodes: Vec<TaskNode>,
}

impl TaskGraph {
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
