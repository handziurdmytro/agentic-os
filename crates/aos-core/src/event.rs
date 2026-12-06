use crate::{Effort, MicroUsd, ModelChoice, ModelRef, NodeId, RequestId, SessionId, Spend};
use serde::{Deserialize, Serialize};

/// Within a session `seq` starts at 0 and increases by exactly 1, across invocations
/// (test: crates/aos-harness/tests/resume.rs::resume_after_turn_limit_completes).
/// Appended events are never modified or deleted. (unchecked)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub session: SessionId,
    pub seq: u64,
    /// Milliseconds since the Unix epoch, supplied by the writer.
    pub at_unix_ms: i64,
    pub node: Option<NodeId>,
    pub kind: EventKind,
}

/// Unknown kinds from newer versions become `Unknown` and lose their payload.
/// (test: src/event.rs::tests::unknown_event_kind_deserializes)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[non_exhaustive]
pub enum EventKind {
    RequestReceived {
        request: RequestId,
        text: String,
    },
    NodeRouted {
        /// `None` for a no-LLM rung.
        choice: Option<ModelChoice>,
    },
    ModelCalled {
        choice: ModelChoice,
        cost: MicroUsd,
    },
    Verified {
        passed: bool,
        /// Failure reason carried into the next attempt.
        reason: Option<String>,
    },
    /// Written once, when the session is created. (unchecked)
    /// Resume takes model, effort and `max_output_tokens` from this event
    /// (test: crates/aos-harness/tests/resume.rs::resumed_request_equals_live_next_request).
    /// A resume with a different tool set is refused
    /// (test: crates/aos-harness/tests/resume.rs::resume_refuses_changed_tool_set).
    SessionStarted {
        task: String,
        model: ModelRef,
        /// `None` when the model runs without an effort setting.
        effort: Option<Effort>,
        /// Absolute path.
        workdir: String,
        /// In the order sent to the model.
        tools: Vec<String>,
        max_output_tokens: u32,
    },
    /// One per invocation (first run and every resume). (unchecked)
    /// `resumed` is false only for the first run
    /// (test: crates/aos-harness/tests/resume.rs::resume_after_turn_limit_completes).
    RunStarted {
        /// Turn ceiling of this invocation only, not of the session. (unchecked)
        max_turns: u32,
        resumed: bool,
    },
    /// Recorded before any of its tool calls run
    /// (test: crates/aos-harness/tests/agent.rs::runs_tool_then_completes).
    /// `turn` is 1-based and counts across the whole session. (unchecked)
    ModelResponded {
        turn: u32,
        /// Verbatim assistant `aos_model::ChatMessage` as raw JSON (aos-core cannot depend on
        /// aos-model); opaque parts such as thinking blocks are replayed unchanged. (unchecked)
        message: serde_json::Value,
        /// Snake_case `aos_model::StopReason`.
        stop: String,
        /// This response only, as reported by the provider; not cumulative.
        /// (test: crates/aos-harness/tests/agent.rs::per_turn_spend_logged)
        spend: Spend,
        /// False when the provider reported `Cost::Unknown`; `spend.cost` is then not a price.
        /// (test: crates/aos-harness/tests/agent.rs::per_turn_spend_logged)
        cost_known: bool,
    },
    /// Appended before the tool has any effect, so a started call without a `ToolFinished` is
    /// never re-run on resume (test: crates/aos-harness/tests/resume.rs::resume_never_reexecutes_started_call).
    /// `call_id` is unique within the session. (unchecked)
    ToolStarted {
        call_id: String,
        name: String,
        /// Exactly as the model sent it.
        input: serde_json::Value,
    },
    /// Irreversible tools only, ordered `ToolStarted -> ToolApproval -> ToolFinished`
    /// (test: crates/aos-harness/tests/resume.rs::resume_runs_unstarted_calls, crates/aos-harness/tests/agent.rs::irreversible_approved_logs_started_approval_finished, crates/aos-harness/tests/agent.rs::irreversible_denied_logs_started_approval_finished).
    /// Appended before the tool has any effect (unchecked); only `approved: true` runs the tool
    /// (test: crates/aos-harness/tests/agent.rs::irreversible_denied_by_default, crates/aos-harness/tests/agent.rs::irreversible_runs_when_approved).
    ToolApproval {
        call_id: String,
        approved: bool,
    },
    /// Exactly one per `call_id`. (unchecked)
    /// A failed tool sets `is_error: true`; it never ends the run
    /// (test: crates/aos-harness/tests/agent.rs::tool_error_becomes_error_result).
    ToolFinished {
        call_id: String,
        /// Text the model receives as the tool result.
        content: String,
        is_error: bool,
    },
    /// The last event of its invocation (test: crates/aos-harness/tests/agent.rs::turn_limit_stops_run).
    /// At most once per invocation. (unchecked)
    RunEnded {
        reason: RunEndReason,
        /// Never contains secrets.
        detail: Option<String>,
    },
    /// A workdir snapshot taken right after the event with seq `after_seq`
    /// (test: crates/aos-harness/tests/checkpoints.rs::checkpoint_after_run_started_and_mutating_tools).
    Checkpoint {
        after_seq: u64,
        /// Hex git object id.
        commit: String,
    },
    /// Appended after the prefix copied from `parent` up to `at_seq`. (unchecked)
    Forked {
        parent: SessionId,
        at_seq: u64,
        #[serde(default)]
        checkpoint: Option<String>,
        #[serde(default)]
        undo: Option<String>,
    },
    #[serde(other)]
    Unknown,
}

/// Unknown reasons from newer versions deserialize as `Unknown`.
/// (test: src/event.rs::tests::run_end_reason_unknown_deserializes)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunEndReason {
    /// The model ended with an end-of-turn stop.
    Completed,
    /// The invocation's `max_turns` was reached.
    TurnLimit,
    /// The spend ledger refused the next model call.
    BudgetExceeded,
    /// The session can be resumed later.
    RateLimited,
    /// A stop the harness does not continue from, e.g. a refusal.
    ModelStopped,
    /// `detail` describes the failure.
    Error,
    /// The user cancelled; the session can be resumed
    /// (test: crates/aos-harness/tests/cancel.rs::cancelled_session_resumes).
    Cancelled,
    #[serde(other)]
    Unknown,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Effort, ModelRef, ProviderId, RunEndReason, Spend};

    #[test]
    fn unknown_event_kind_deserializes() {
        let raw = r#"{"session":"s","seq":0,"at_unix_ms":1,"node":null,"kind":{"type":"from_the_future","x":1}}"#;
        let ev: Event = serde_json::from_str(raw).unwrap();
        assert_eq!(ev.kind, EventKind::Unknown);
    }

    fn m2_model() -> ModelRef {
        ModelRef::new(ProviderId::new("anthropic").unwrap(), "claude-haiku-5-5").unwrap()
    }

    fn m2_kinds() -> Vec<EventKind> {
        let spend = Spend {
            cost: MicroUsd(1200),
            input_tokens: 10,
            cache_write_tokens: 2,
            cache_read_tokens: 3,
            output_tokens: 4,
        };
        vec![
            EventKind::SessionStarted {
                task: "fix the parser".into(),
                model: m2_model(),
                effort: Some(Effort::High),
                workdir: "/work/repo".into(),
                tools: vec!["read_file".into(), "bash".into()],
                max_output_tokens: 8192,
            },
            EventKind::RunStarted {
                max_turns: 20,
                resumed: true,
            },
            EventKind::ModelResponded {
                turn: 1,
                message: serde_json::json!({
                    "role": "assistant",
                    "parts": [{"type": "text", "text": "hi"}]
                }),
                stop: "tool_use".into(),
                spend,
                cost_known: false,
            },
            EventKind::ToolStarted {
                call_id: "toolu_1".into(),
                name: "bash".into(),
                input: serde_json::json!({"command": "ls"}),
            },
            EventKind::ToolApproval {
                call_id: "toolu_1".into(),
                approved: false,
            },
            EventKind::ToolFinished {
                call_id: "toolu_1".into(),
                content: "denied".into(),
                is_error: true,
            },
            EventKind::RunEnded {
                reason: RunEndReason::BudgetExceeded,
                detail: Some("cap reached".into()),
            },
            EventKind::Checkpoint {
                after_seq: 5,
                commit: "0123abcd".into(),
            },
            EventKind::Forked {
                parent: SessionId::new("parent").unwrap(),
                at_seq: 4,
                checkpoint: Some("0123abcd".into()),
                undo: Some("4567ef01".into()),
            },
        ]
    }

    #[test]
    fn m2_kinds_round_trip() {
        for kind in m2_kinds() {
            let value = serde_json::to_value(&kind).unwrap();
            let back: EventKind = serde_json::from_value(value).unwrap();
            assert_eq!(back, kind);
        }
    }

    #[test]
    fn m2_kind_tags_are_snake_case() {
        let tags: Vec<String> = m2_kinds()
            .iter()
            .map(|kind| {
                let value = serde_json::to_value(kind).unwrap();
                value["type"].as_str().unwrap().to_owned()
            })
            .collect();
        assert_eq!(
            tags,
            [
                "session_started",
                "run_started",
                "model_responded",
                "tool_started",
                "tool_approval",
                "tool_finished",
                "run_ended",
                "checkpoint",
                "forked",
            ]
        );
    }

    #[test]
    fn cancelled_reason_round_trips() {
        let value = serde_json::to_value(RunEndReason::Cancelled).unwrap();
        assert_eq!(value, serde_json::json!("cancelled"));
        let back: RunEndReason = serde_json::from_value(value).unwrap();
        assert_eq!(back, RunEndReason::Cancelled);
    }

    #[test]
    fn forked_without_optional_fields_deserializes() {
        let raw = r#"{"type":"forked","parent":"p","at_seq":7}"#;
        let kind: EventKind = serde_json::from_str(raw).unwrap();
        assert_eq!(
            kind,
            EventKind::Forked {
                parent: SessionId::new("p").unwrap(),
                at_seq: 7,
                checkpoint: None,
                undo: None,
            }
        );
    }

    #[test]
    fn run_end_reason_unknown_deserializes() {
        let reason: RunEndReason = serde_json::from_str(r#""from_the_future""#).unwrap();
        assert_eq!(reason, RunEndReason::Unknown);
        let known: RunEndReason = serde_json::from_str(r#""turn_limit""#).unwrap();
        assert_eq!(known, RunEndReason::TurnLimit);
    }
}
