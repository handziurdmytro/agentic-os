//! Events: the append-only log is the source of truth (kb/decisions/ADR-0002).

use crate::{Effort, MicroUsd, ModelChoice, ModelRef, NodeId, RequestId, SessionId, Spend};
use serde::{Deserialize, Serialize};

/// One log record. Invariant: within a session, `seq` starts at 0 and increases by exactly 1;
/// events are never modified or deleted once appended.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub session: SessionId,
    pub seq: u64,
    /// Milliseconds since the Unix epoch, supplied by the writer (aos-core reads no clock).
    pub at_unix_ms: i64,
    pub node: Option<NodeId>,
    pub kind: EventKind,
}

/// What happened. Invariant: logs written by newer AOS versions still deserialize — unknown
/// kinds become [`EventKind::Unknown`] (their payload is dropped by older readers).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[non_exhaustive]
pub enum EventKind {
    RequestReceived {
        request: RequestId,
        text: String,
    },
    /// The router chose a model configuration for a node attempt.
    NodeRouted {
        /// Chosen configuration (or `None` for a no-LLM rung).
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
    /// Written once when a session is created. Invariant: no later event changes these values;
    /// a resume that asks for another model, effort or tool set is refused (I8).
    SessionStarted {
        /// The request text the session works on.
        task: String,
        /// Model fixed for every turn of the session.
        model: ModelRef,
        /// Top-level thinking effort, `None` when the model is run without an effort setting.
        effort: Option<Effort>,
        /// Absolute path of the working directory the tools operate in.
        workdir: String,
        /// Names of the tools offered to the model, in the order they were sent.
        tools: Vec<String>,
        /// Output token ceiling sent with every model call of the session.
        max_output_tokens: u32,
    },
    /// One per CLI invocation: the first run and every resume. Invariant: `max_turns` is the
    /// turn ceiling for this invocation; `resumed` is false only for the first run of a session.
    RunStarted {
        max_turns: u32,
        /// True when this invocation rebuilt the session from earlier events.
        resumed: bool,
    },
    /// One model response, recorded before any of its tool calls run. Invariant: `turn` is
    /// 1-based and counts across the whole session; `message` is the verbatim assistant
    /// `ChatMessage` JSON, including opaque parts (thinking blocks) that must be replayed unchanged.
    ModelResponded {
        turn: u32,
        /// Serialized `aos_model::ChatMessage` with role `assistant`. Kept as raw JSON because
        /// aos-core cannot depend on aos-model.
        message: serde_json::Value,
        /// Snake_case `aos_model::StopReason` of this response (e.g. `end_turn`, `tool_use`).
        stop: String,
        /// Spend of this single response, as reported by the provider.
        spend: Spend,
        /// False when the provider reported `Cost::Unknown`; `spend.cost` is then not a price.
        cost_known: bool,
    },
    /// A tool call was about to run. Invariant: appended before the tool has any effect, so a
    /// started call without a matching `ToolFinished` is never re-run on resume.
    ToolStarted {
        /// Id the model gave this call; unique within the session.
        call_id: String,
        name: String,
        /// The tool input exactly as the model sent it.
        input: serde_json::Value,
    },
    /// The approval decision for an irreversible tool call. Invariant: appended before the call
    /// runs, and only a call with `approved: true` may proceed to its `ToolStarted`.
    ToolApproval {
        call_id: String,
        approved: bool,
    },
    /// The result returned to the model for a call. Invariant: exactly one per `call_id`;
    /// a failed tool is reported with `is_error: true`, never by ending the run.
    ToolFinished {
        call_id: String,
        /// Text the model receives as the tool result.
        content: String,
        is_error: bool,
    },
    /// The run stopped. Invariant: appended at most once per invocation, and it is the last
    /// event of that invocation.
    RunEnded {
        reason: RunEndReason,
        /// Human-readable context for `reason`; never contains secrets, `None` when there is none.
        detail: Option<String>,
    },
    /// An event kind this version does not know.
    #[serde(other)]
    Unknown,
}

/// Why a run stopped. Invariant: unknown reasons from newer versions deserialize as
/// [`RunEndReason::Unknown`] instead of failing the whole log read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunEndReason {
    /// The model finished its work with an end-of-turn stop.
    Completed,
    /// The run reached the `max_turns` ceiling of its invocation.
    TurnLimit,
    /// The spend ledger refused the next model call (ADR-0011).
    BudgetExceeded,
    /// The provider rate limit stopped the run; the session can be resumed later.
    RateLimited,
    /// The model stopped for a reason the harness does not continue from (e.g. refusal).
    ModelStopped,
    /// The run failed on an internal or provider error; `detail` describes it.
    Error,
    /// A reason this version does not know.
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
            ]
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
