//! # aos-planner
//!
//! Single responsibility: turn a request into a [`TaskGraph`] (decomposition prompts on a strong
//! model) and validate it deterministically — acyclic, unique ids, resolvable deps,
//! non-overlapping write scopes for parallel nodes, budgets within the request budget.
//!
//! Invariants: no graph reaches the kernel without passing [`validate`]; re-planning after two
//! consecutive failures of a node replaces that node's subgraph, never the passed part of the graph.
#![forbid(unsafe_code)]

use aos_core::{BoxFuture, Budget, NodeId, RequestId, TaskGraph};
use serde::{Deserialize, Serialize};

/// Errors of aos-planner.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The operation is not implemented yet (M0 stub).
    #[error("not implemented yet: {0}")]
    Unimplemented(&'static str),
}

/// Result alias for aos-planner.
pub type Result<T> = std::result::Result<T, Error>;

/// Input to planning. Invariant: `budget` is the whole request's ceiling.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanRequest {
    /// Request id.
    pub request: RequestId,
    /// The user's text.
    pub text: String,
    /// Request budget.
    pub budget: Budget,
}

/// A structural problem in a graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GraphError {
    /// Two nodes share an id.
    DuplicateId {
        /// The id.
        id: NodeId,
    },
    /// A dependency does not resolve.
    UnknownDep {
        /// The node.
        node: NodeId,
        /// The missing dependency.
        dep: NodeId,
    },
    /// Nodes on a dependency cycle.
    Cycle {
        /// The nodes.
        nodes: Vec<NodeId>,
    },
    /// Two nodes that may run in parallel have overlapping write scopes.
    ScopeOverlap {
        /// First node.
        a: NodeId,
        /// Second node.
        b: NodeId,
    },
}

/// Validates `graph`; returns every problem found.
pub fn validate(graph: &TaskGraph) -> std::result::Result<(), Vec<GraphError>> {
    let _ = graph;
    todo!("M3: aos-planner graph validation")
}

/// Produces and repairs task graphs.
pub trait Planner: Send + Sync {
    /// Decomposes a request.
    fn plan(&self, request: PlanRequest) -> BoxFuture<'_, Result<TaskGraph>>;
    /// Re-decomposes `failed` after two consecutive verification failures.
    fn replan<'a>(
        &'a self,
        graph: &'a TaskGraph,
        failed: &'a NodeId,
        reason: &'a str,
    ) -> BoxFuture<'a, Result<TaskGraph>>;
}
