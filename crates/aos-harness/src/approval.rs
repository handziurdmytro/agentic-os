use aos_core::BoxFuture;
use aos_tools::Risk;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A request for the user's decision on one tool call. Invariant: `input` is the tool input
/// exactly as the model sent it; `risk` is the declared risk of `tool` (unchecked).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApprovalRequest {
    pub call_id: String,
    pub tool: String,
    pub input: Value,
    pub risk: Risk,
}

/// Decides approval requests. Invariant: only a human-facing implementation may return `true`;
/// no model and no automatic policy approves an irreversible call. Non-interactive means deny (unchecked).
pub trait Approver: Send + Sync {
    /// True when the call may run.
    fn approve<'a>(&'a self, req: &'a ApprovalRequest) -> BoxFuture<'a, bool>;
}

/// Denies every request. Invariant: the default approver of non-interactive runs (unchecked).
#[derive(Debug, Clone, Copy, Default)]
pub struct DenyAll;

impl Approver for DenyAll {
    fn approve<'a>(&'a self, _req: &'a ApprovalRequest) -> BoxFuture<'a, bool> {
        Box::pin(async { false })
    }
}
