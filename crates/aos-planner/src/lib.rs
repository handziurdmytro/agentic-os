#![forbid(unsafe_code)]

use aos_core::{BoxFuture, Budget, NodeId, RequestId, TaskGraph};
use serde::{Deserialize, Serialize};

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("not implemented yet: {0}")]
    Unimplemented(&'static str),
}

pub type Result<T> = std::result::Result<T, Error>;

/// Invariant: `budget` is the whole request's ceiling (unchecked).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanRequest {
    pub request: RequestId,
    pub text: String,
    pub budget: Budget,
}

/// A structural problem in a graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GraphError {
    DuplicateId {
        id: NodeId,
    },
    UnknownDep {
        node: NodeId,
        dep: NodeId,
    },
    Cycle {
        nodes: Vec<NodeId>,
    },
    /// Two nodes that may run in parallel have overlapping write scopes.
    ScopeOverlap {
        a: NodeId,
        b: NodeId,
    },
}

/// Returns every problem found: cycles, duplicate ids, unknown deps, overlapping write scopes of
/// parallel nodes. No graph reaches the kernel without passing it (unchecked).
pub fn validate(graph: &TaskGraph) -> std::result::Result<(), Vec<GraphError>> {
    let _ = graph;
    todo!("M3: aos-planner graph validation")
}

pub trait Planner: Send + Sync {
    fn plan(&self, request: PlanRequest) -> BoxFuture<'_, Result<TaskGraph>>;
    /// Re-decomposes `failed` after two consecutive verification failures. Never replaces the
    /// passed part of `graph` (unchecked).
    fn replan<'a>(
        &'a self,
        graph: &'a TaskGraph,
        failed: &'a NodeId,
        reason: &'a str,
    ) -> BoxFuture<'a, Result<TaskGraph>>;
}
