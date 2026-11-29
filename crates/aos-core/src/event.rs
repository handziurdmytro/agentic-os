//! Events: the append-only log is the source of truth (kb/decisions/ADR-0002).

use crate::{MicroUsd, ModelChoice, NodeId, RequestId, SessionId};
use serde::{Deserialize, Serialize};

/// One log record. Invariant: within a session, `seq` starts at 0 and increases by exactly 1;
/// events are never modified or deleted once appended.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    /// Session this event belongs to.
    pub session: SessionId,
    /// Position in the session log.
    pub seq: u64,
    /// Milliseconds since the Unix epoch, supplied by the writer (aos-core reads no clock).
    pub at_unix_ms: i64,
    /// Node the event concerns, if any.
    pub node: Option<NodeId>,
    /// What happened.
    pub kind: EventKind,
}

/// What happened. Invariant: logs written by newer AOS versions still deserialize — unknown
/// kinds become [`EventKind::Unknown`] (their payload is dropped by older readers).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[non_exhaustive]
pub enum EventKind {
    /// A request entered the system.
    RequestReceived {
        /// Request id.
        request: RequestId,
        /// The user's text.
        text: String,
    },
    /// The router chose a model configuration for a node attempt.
    NodeRouted {
        /// Chosen configuration (or `None` for a no-LLM rung).
        choice: Option<ModelChoice>,
    },
    /// A model call finished.
    ModelCalled {
        /// Configuration used.
        choice: ModelChoice,
        /// Cost of the call.
        cost: MicroUsd,
    },
    /// Verification of a node attempt finished.
    Verified {
        /// Whether all checks passed.
        passed: bool,
        /// Failure reason carried into the next attempt.
        reason: Option<String>,
    },
    /// An event kind this version does not know.
    #[serde(other)]
    Unknown,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_event_kind_deserializes() {
        let raw = r#"{"session":"s","seq":0,"at_unix_ms":1,"node":null,"kind":{"type":"from_the_future","x":1}}"#;
        let ev: Event = serde_json::from_str(raw).unwrap();
        assert_eq!(ev.kind, EventKind::Unknown);
    }
}
