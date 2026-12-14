use crate::{Effort, MicroUsd, ModelChoice, ModelRef, NodeId, RequestId, SessionId, Spend, Tier};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub session: SessionId,
    pub seq: u64,
    pub at_unix_ms: i64,
    pub node: Option<NodeId>,
    pub kind: EventKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[non_exhaustive]
pub enum EventKind {
    RequestReceived {
        request: RequestId,
        text: String,
        #[serde(default)]
        workdir: String,
    },
    NodeRouted {
        choice: Option<ModelChoice>,
        #[serde(default)]
        source: String,
        #[serde(default)]
        expected_cost: MicroUsd,
        #[serde(default)]
        observations: u32,
    },
    ModelCalled {
        choice: ModelChoice,
        cost: MicroUsd,
    },
    Verified {
        passed: bool,
        reason: Option<String>,
    },
    SessionStarted {
        task: String,
        model: ModelRef,
        effort: Option<Effort>,
        workdir: String,
        tools: Vec<String>,
        max_output_tokens: u32,
    },
    RunStarted {
        max_turns: u32,
        resumed: bool,
    },
    ModelResponded {
        turn: u32,
        message: serde_json::Value,
        stop: String,
        spend: Spend,
        cost_known: bool,
    },
    ToolStarted {
        call_id: String,
        name: String,
        input: serde_json::Value,
    },
    ToolApproval {
        call_id: String,
        approved: bool,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        reason: String,
    },
    ToolFinished {
        call_id: String,
        content: String,
        is_error: bool,
    },
    RunEnded {
        reason: RunEndReason,
        detail: Option<String>,
    },
    Checkpoint {
        after_seq: u64,
        commit: String,
    },
    Forked {
        parent: SessionId,
        at_seq: u64,
        #[serde(default)]
        checkpoint: Option<String>,
        #[serde(default)]
        undo: Option<String>,
    },
    UserMessage {
        text: String,
    },
    ShellExecuted {
        call_id: String,
        record: ShellRecord,
    },
    Decided {
        question: String,
        backend: String,
        value: serde_json::Value,
        probability: f64,
        cost: MicroUsd,
    },
    Planned {
        nodes: Vec<PlannedNode>,
        cost: MicroUsd,
        replan: bool,
        accepted: bool,
    },
    AttemptRecorded {
        session: SessionId,
        model: String,
        effort: Option<Effort>,
        passed: bool,
        cost: MicroUsd,
        #[serde(default)]
        reason: String,
        #[serde(default)]
        kind: String,
        #[serde(default)]
        planned_complexity: u8,
        #[serde(default)]
        complexity: u8,
        #[serde(default)]
        advisor: Option<Tier>,
        #[serde(default)]
        interrupted: bool,
        #[serde(default)]
        budget: MicroUsd,
    },
    FollowUpReceived {
        text: String,
    },
    ContextAssembled {
        #[serde(default)]
        items: Vec<ContextItemRef>,
        #[serde(default)]
        tokens: u64,
        #[serde(default)]
        budget: u64,
        #[serde(default)]
        error: Option<String>,
    },
    LessonsRecorded {
        #[serde(default)]
        written: Vec<String>,
        #[serde(default)]
        updated: Vec<String>,
        #[serde(default)]
        dropped: u32,
        #[serde(default)]
        cost: MicroUsd,
        #[serde(default)]
        error: Option<String>,
    },
    CapabilityDenied {
        call_id: String,
        tool: String,
        #[serde(default)]
        reason: String,
    },
    NodeMerged {
        #[serde(default)]
        files: Vec<String>,
    },
    AttemptReported {
        key: String,
        #[serde(default)]
        report: serde_json::Value,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextItemRef {
    pub source: String,
    #[serde(default)]
    pub tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedNode {
    pub id: NodeId,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ShellRecord {
    pub command: String,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub stdout: String,
    #[serde(default)]
    pub stderr: String,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub timed_out: bool,
    #[serde(default)]
    pub risk: String,
    #[serde(default)]
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunEndReason {
    Completed,
    TurnLimit,
    BudgetExceeded,
    RateLimited,
    ModelStopped,
    Error,
    Cancelled,
    #[serde(other)]
    Unknown,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Effort, ModelRef, NodeId, ProviderId, RunEndReason, Spend};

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
                reason: String::new(),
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
            EventKind::UserMessage {
                text: "now add tests".into(),
            },
            EventKind::ShellExecuted {
                call_id: "toolu_2".into(),
                record: ShellRecord {
                    command: "echo hi > a.txt".into(),
                    cwd: ".".into(),
                    exit_code: Some(0),
                    stdout: String::new(),
                    stderr: String::new(),
                    duration_ms: 12,
                    timed_out: false,
                    risk: "reversible".into(),
                    reason: "writes inside the workdir".into(),
                },
            },
            EventKind::Decided {
                question: "accept-1".into(),
                backend: "jev:jev-1.14.0".into(),
                value: serde_json::json!({"kind": "yes", "value": true}),
                probability: 0.875,
                cost: MicroUsd(3),
            },
            EventKind::Planned {
                nodes: vec![PlannedNode {
                    id: NodeId::new("a").unwrap(),
                    title: "make a".into(),
                }],
                cost: MicroUsd(40),
                replan: true,
                accepted: false,
            },
            EventKind::AttemptRecorded {
                session: SessionId::new("req-a-1").unwrap(),
                model: "claude-haiku-5-5".into(),
                effort: Some(Effort::Low),
                passed: true,
                cost: MicroUsd(17),
                reason: "all checks passed".into(),
                kind: "rust-fn".into(),
                planned_complexity: 2,
                complexity: 4,
                advisor: Some(Tier::Opus),
                interrupted: false,
                budget: MicroUsd(150_000),
            },
            EventKind::FollowUpReceived {
                text: "also add a test".into(),
            },
            EventKind::RequestReceived {
                request: RequestId::new("req-1").unwrap(),
                text: "build it".into(),
                workdir: "/work/repo".into(),
            },
            EventKind::ContextAssembled {
                items: vec![ContextItemRef {
                    source: "src/lib.rs:1-40".into(),
                    tokens: 512,
                }],
                tokens: 512,
                budget: 8_000,
                error: None,
            },
            EventKind::LessonsRecorded {
                written: vec!["cargo-fmt-before-clippy".into()],
                updated: vec!["old-lesson".into()],
                dropped: 1,
                cost: MicroUsd(420),
                error: None,
            },
            EventKind::CapabilityDenied {
                call_id: "toolu_3".into(),
                tool: "write_file".into(),
                reason: "outside this node's write scope: src/b.rs; allowed: src/a.rs".into(),
            },
            EventKind::NodeMerged {
                files: vec!["src/a.rs".into()],
            },
            EventKind::AttemptReported {
                key: "req-1:a:1".into(),
                report: serde_json::json!({"passed": true}),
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
                "user_message",
                "shell_executed",
                "decided",
                "planned",
                "attempt_recorded",
                "follow_up_received",
                "request_received",
                "context_assembled",
                "lessons_recorded",
                "capability_denied",
                "node_merged",
                "attempt_reported",
            ]
        );
    }

    #[test]
    fn capability_denied_without_reason_deserializes() {
        let raw = r#"{"type":"capability_denied","call_id":"c1","tool":"bash","extra":1}"#;
        let kind: EventKind = serde_json::from_str(raw).unwrap();
        assert_eq!(
            kind,
            EventKind::CapabilityDenied {
                call_id: "c1".into(),
                tool: "bash".into(),
                reason: String::new(),
            }
        );
    }

    #[test]
    fn tool_approval_reason_is_optional_and_omitted_when_empty() {
        let raw = r#"{"type":"tool_approval","call_id":"c1","approved":true}"#;
        let kind: EventKind = serde_json::from_str(raw).unwrap();
        assert_eq!(
            kind,
            EventKind::ToolApproval {
                call_id: "c1".into(),
                approved: true,
                reason: String::new(),
            }
        );
        assert_eq!(serde_json::to_string(&kind).unwrap(), raw);
        let granted = EventKind::ToolApproval {
            call_id: "c1".into(),
            approved: true,
            reason: "granted by --allow-mcp".into(),
        };
        let v = serde_json::to_value(&granted).unwrap();
        assert_eq!(v["reason"], "granted by --allow-mcp");
    }

    #[test]
    fn context_assembled_with_missing_fields_deserializes() {
        let raw = r#"{"type":"context_assembled","error":"count failed","extra":1}"#;
        let kind: EventKind = serde_json::from_str(raw).unwrap();
        assert_eq!(
            kind,
            EventKind::ContextAssembled {
                items: vec![],
                tokens: 0,
                budget: 0,
                error: Some("count failed".into()),
            }
        );
        let item: ContextItemRef = serde_json::from_str(r#"{"source":"kb:x"}"#).unwrap();
        assert_eq!(item.tokens, 0);
    }

    #[test]
    fn node_merged_without_files_deserializes() {
        let raw = r#"{"type":"node_merged"}"#;
        let kind: EventKind = serde_json::from_str(raw).unwrap();
        assert_eq!(kind, EventKind::NodeMerged { files: vec![] });
    }

    #[test]
    fn lessons_recorded_with_missing_fields_deserializes() {
        let raw = r#"{"type":"lessons_recorded","error":"bad json","extra":true}"#;
        let kind: EventKind = serde_json::from_str(raw).unwrap();
        assert_eq!(
            kind,
            EventKind::LessonsRecorded {
                written: vec![],
                updated: vec![],
                dropped: 0,
                cost: MicroUsd(0),
                error: Some("bad json".into()),
            }
        );
    }

    #[test]
    fn node_routed_without_reason_deserializes() {
        let raw = r#"{"type":"node_routed","choice":null}"#;
        let kind: EventKind = serde_json::from_str(raw).unwrap();
        assert_eq!(
            kind,
            EventKind::NodeRouted {
                choice: None,
                source: String::new(),
                expected_cost: MicroUsd(0),
                observations: 0,
            }
        );
    }

    #[test]
    fn attempt_recorded_without_reason_deserializes() {
        let raw = r#"{"type":"attempt_recorded","session":"s","model":"m","effort":null,"passed":false,"cost":5}"#;
        let kind: EventKind = serde_json::from_str(raw).unwrap();
        assert_eq!(
            kind,
            EventKind::AttemptRecorded {
                session: SessionId::new("s").unwrap(),
                model: "m".into(),
                effort: None,
                passed: false,
                cost: MicroUsd(5),
                reason: String::new(),
                kind: String::new(),
                planned_complexity: 0,
                complexity: 0,
                advisor: None,
                interrupted: false,
                budget: MicroUsd(0),
            }
        );
    }

    #[test]
    fn follow_up_and_request_without_workdir_deserialize() {
        let raw = r#"{"type":"request_received","request":"r","text":"t"}"#;
        let kind: EventKind = serde_json::from_str(raw).unwrap();
        assert_eq!(
            kind,
            EventKind::RequestReceived {
                request: RequestId::new("r").unwrap(),
                text: "t".into(),
                workdir: String::new(),
            }
        );
        let raw = r#"{"type":"follow_up_received","text":"more","extra":1}"#;
        let kind: EventKind = serde_json::from_str(raw).unwrap();
        assert_eq!(
            kind,
            EventKind::FollowUpReceived {
                text: "more".into()
            }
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
    fn shell_record_defaults_missing_fields() {
        let raw = r#"{"type":"shell_executed","call_id":"c","record":{"command":"ls"}}"#;
        let kind: EventKind = serde_json::from_str(raw).unwrap();
        assert_eq!(
            kind,
            EventKind::ShellExecuted {
                call_id: "c".into(),
                record: ShellRecord {
                    command: "ls".into(),
                    ..ShellRecord::default()
                },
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
