//! # aos-core
//!
//! Single responsibility: the shared vocabulary of AOS — ids, the task graph, budgets and money,
//! capabilities, events and model choices. Every other crate depends on this one; it depends on
//! nothing that does I/O or needs an async runtime.
//!
//! Invariants (kb/architecture/invariants.md):
//! - Every public type here crosses crate boundaries, so it is `Serialize + Deserialize` and its
//!   doc comment states what is always true of a value of it.
//! - Money is integer micro-USD ([`MicroUsd`]); never floating point.
//! - Persisted enums that newer AOS versions may extend ([`EventKind`]) deserialize unknown
//!   variants instead of failing.
#![forbid(unsafe_code)]

mod budget;
mod capability;
mod error;
mod event;
mod future;
mod ids;
mod model;
mod task;

pub use budget::{Budget, MicroUsd, Spend};
pub use capability::{Capability, CapabilitySet};
pub use error::{Error, Result};
pub use event::{Event, EventKind, RunEndReason};
pub use future::BoxFuture;
pub use ids::{AttemptId, NodeId, RequestId, SessionId};
pub use model::{Effort, ModelChoice, ModelRef, ModelRefError, ProviderId, Rung, Tier};
pub use task::{Complexity, NodeStatus, Risk, Scope, TaskGraph, TaskNode};
