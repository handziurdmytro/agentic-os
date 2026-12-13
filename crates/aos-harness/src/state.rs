use crate::{Error, Result};
use aos_core::{Effort, Event, EventKind, ModelRef, RunEndReason, Spend};
use aos_model::{ChatMessage, Part, Role};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionConfig {
    pub task: String,
    pub model: ModelRef,
    pub effort: Option<Effort>,
    pub workdir: String,
    pub tools: Vec<String>,
    pub max_output_tokens: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingCall {
    pub call_id: String,
    pub name: String,
    pub input: Value,
    pub started: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionState {
    pub config: SessionConfig,
    pub messages: Vec<ChatMessage>,
    pub turns: u32,
    pub spend: Spend,
    pub pending: Vec<PendingCall>,
    pub last_end: Option<RunEndReason>,
    pub next_seq: u64,
}

pub fn user_task_message(task: &str, workdir: &str) -> ChatMessage {
    ChatMessage {
        role: Role::User,
        parts: vec![Part::Text {
            text: format!("Working directory: {workdir}\n\nTask:\n{task}"),
        }],
    }
}

pub fn user_text_message(text: &str) -> ChatMessage {
    ChatMessage {
        role: Role::User,
        parts: vec![Part::Text {
            text: text.to_owned(),
        }],
    }
}

pub fn tool_results_message(results: &[(String, String, bool)]) -> ChatMessage {
    ChatMessage {
        role: Role::User,
        parts: results
            .iter()
            .map(|(call_id, content, is_error)| Part::ToolResult {
                call_id: call_id.clone(),
                content: vec![Part::Text {
                    text: content.clone(),
                }],
                is_error: *is_error,
            })
            .collect(),
    }
}

fn corrupt(seq: u64, reason: &'static str) -> Error {
    Error::CorruptLog { seq, reason }
}

pub fn project(events: &[Event]) -> Result<SessionState> {
    let Some(first) = events.first() else {
        return Err(match aos_core::SessionId::new("<empty log>") {
            Ok(id) => Error::SessionNotFound(id),
            Err(_) => corrupt(0, "empty log"),
        });
    };
    let EventKind::SessionStarted {
        task,
        model,
        effort,
        workdir,
        tools,
        max_output_tokens,
    } = &first.kind
    else {
        return Err(corrupt(first.seq, "first event is not session_started"));
    };
    let config = SessionConfig {
        task: task.clone(),
        model: model.clone(),
        effort: *effort,
        workdir: workdir.clone(),
        tools: tools.clone(),
        max_output_tokens: *max_output_tokens,
    };
    let mut state = SessionState {
        messages: vec![user_task_message(task, workdir)],
        config,
        turns: 0,
        spend: Spend::default(),
        pending: Vec::new(),
        last_end: None,
        next_seq: 0,
    };
    let mut results: Vec<Option<(String, bool)>> = Vec::new();

    for (i, event) in events.iter().enumerate() {
        if event.seq != i as u64 {
            return Err(corrupt(event.seq, "seq is not contiguous from 0"));
        }
        state.next_seq = event.seq + 1;
        match &event.kind {
            EventKind::SessionStarted { .. } if i > 0 => {
                return Err(corrupt(event.seq, "duplicate session_started"));
            }
            EventKind::ModelResponded {
                turn,
                message,
                spend,
                ..
            } => {
                if !state.pending.is_empty() {
                    return Err(corrupt(event.seq, "model response while calls are pending"));
                }
                let msg: ChatMessage = serde_json::from_value(message.clone())
                    .map_err(|_| corrupt(event.seq, "message is not a chat message"))?;
                if msg.role != Role::Assistant {
                    return Err(corrupt(
                        event.seq,
                        "model response is not an assistant message",
                    ));
                }
                state.pending = msg
                    .parts
                    .iter()
                    .filter_map(|p| match p {
                        Part::ToolCall { id, name, input } => Some(PendingCall {
                            call_id: id.clone(),
                            name: name.clone(),
                            input: input.clone(),
                            started: false,
                        }),
                        _ => None,
                    })
                    .collect();
                results = vec![None; state.pending.len()];
                state.messages.push(msg);
                state.turns = *turn;
                let s = &mut state.spend;
                s.cost.0 = s.cost.0.saturating_add(spend.cost.0);
                s.input_tokens = s.input_tokens.saturating_add(spend.input_tokens);
                s.cache_write_tokens = s
                    .cache_write_tokens
                    .saturating_add(spend.cache_write_tokens);
                s.cache_read_tokens = s.cache_read_tokens.saturating_add(spend.cache_read_tokens);
                s.output_tokens = s.output_tokens.saturating_add(spend.output_tokens);
            }
            EventKind::ToolStarted { call_id, .. } => {
                let call = state
                    .pending
                    .iter_mut()
                    .find(|c| &c.call_id == call_id)
                    .ok_or_else(|| corrupt(event.seq, "tool_started for unknown call"))?;
                call.started = true;
            }
            EventKind::ToolFinished {
                call_id,
                content,
                is_error,
            } => {
                let idx = state
                    .pending
                    .iter()
                    .position(|c| &c.call_id == call_id)
                    .ok_or_else(|| corrupt(event.seq, "tool_finished for unknown call"))?;
                if results[idx].is_some() {
                    return Err(corrupt(event.seq, "duplicate tool_finished"));
                }
                results[idx] = Some((content.clone(), *is_error));
                if results.iter().all(Option::is_some) {
                    let grouped: Vec<(String, String, bool)> = state
                        .pending
                        .iter()
                        .zip(results.drain(..))
                        .filter_map(|(c, r)| r.map(|(t, e)| (c.call_id.clone(), t, e)))
                        .collect();
                    state.messages.push(tool_results_message(&grouped));
                    state.pending.clear();
                }
            }
            EventKind::Decided { cost, .. } => {
                state.spend.cost = state.spend.cost.saturating_add(*cost);
            }
            EventKind::RunEnded { reason, .. } => state.last_end = Some(*reason),
            EventKind::UserMessage { text } => {
                if !state.pending.is_empty() {
                    return Err(corrupt(event.seq, "user message while calls are pending"));
                }
                if !matches!(state.messages.last(), Some(m) if m.role == Role::Assistant) {
                    return Err(corrupt(
                        event.seq,
                        "user message does not follow an assistant message",
                    ));
                }
                state.messages.push(user_text_message(text));
                state.last_end = None;
            }
            _ => {}
        }
    }
    Ok(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aos_core::{MicroUsd, ProviderId, SessionId};
    use serde_json::json;

    fn ev(seq: u64, kind: EventKind) -> Event {
        Event {
            session: SessionId::new("s").unwrap(),
            seq,
            at_unix_ms: 0,
            node: None,
            kind,
        }
    }

    fn started() -> EventKind {
        EventKind::SessionStarted {
            task: "fix".into(),
            model: ModelRef::new(ProviderId::new("anthropic").unwrap(), "m").unwrap(),
            effort: None,
            workdir: "/w".into(),
            tools: vec!["bash".into()],
            max_output_tokens: 100,
        }
    }

    fn spend(cost: u64, out: u64) -> Spend {
        Spend {
            cost: MicroUsd(cost),
            output_tokens: out,
            ..Spend::default()
        }
    }

    fn responded(turn: u32, calls: &[&str], sp: Spend) -> EventKind {
        let mut parts = vec![json!({"type": "text", "text": "ok"})];
        for id in calls {
            parts.push(json!({"type": "tool_call", "id": id, "name": "bash", "input": {"c": id}}));
        }
        EventKind::ModelResponded {
            turn,
            message: json!({"role": "assistant", "parts": parts}),
            stop: "tool_use".into(),
            spend: sp,
            cost_known: true,
        }
    }

    fn start(id: &str) -> EventKind {
        EventKind::ToolStarted {
            call_id: id.into(),
            name: "bash".into(),
            input: json!({}),
        }
    }

    fn fin(id: &str) -> EventKind {
        EventKind::ToolFinished {
            call_id: id.into(),
            content: format!("out-{id}"),
            is_error: id == "b",
        }
    }

    fn log(kinds: Vec<EventKind>) -> Vec<Event> {
        kinds
            .into_iter()
            .enumerate()
            .map(|(i, k)| ev(i as u64, k))
            .collect()
    }

    #[test]
    fn projects_task_and_turns() {
        let s = project(&log(vec![started(), responded(1, &[], spend(1, 1))])).unwrap();
        assert_eq!(s.messages.len(), 2);
        assert_eq!(s.messages[0], user_task_message("fix", "/w"));
        assert_eq!(s.turns, 1);
        assert_eq!(s.next_seq, 2);
        assert!(s.pending.is_empty());
    }

    #[test]
    fn tool_results_grouped_in_call_order() {
        let s = project(&log(vec![
            started(),
            responded(1, &["a", "b"], spend(0, 0)),
            start("a"),
            start("b"),
            fin("b"),
            fin("a"),
        ]))
        .unwrap();
        assert!(s.pending.is_empty());
        let expected = tool_results_message(&[
            ("a".into(), "out-a".into(), false),
            ("b".into(), "out-b".into(), true),
        ]);
        assert_eq!(s.messages.last().unwrap(), &expected);
    }

    #[test]
    fn unfinished_calls_stay_pending() {
        let s = project(&log(vec![
            started(),
            responded(1, &["a", "b"], spend(0, 0)),
            start("a"),
            fin("a"),
        ]))
        .unwrap();
        assert_eq!(s.messages.len(), 2);
        assert_eq!(s.pending.len(), 2);
        assert!(s.pending[0].started);
        assert!(!s.pending[1].started);
    }

    #[test]
    fn spend_sums_all_turns() {
        let s = project(&log(vec![
            started(),
            responded(1, &[], spend(5, 2)),
            responded(2, &[], spend(7, 3)),
        ]))
        .unwrap();
        assert_eq!(s.spend, spend(12, 5));
        assert_eq!(s.turns, 2);
    }

    #[test]
    fn decided_adds_cost_only() {
        let s = project(&log(vec![
            started(),
            responded(1, &[], spend(5, 2)),
            EventKind::Decided {
                question: "injection".into(),
                backend: "fake".into(),
                value: json!({"kind": "yes", "value": false}),
                probability: 0.1,
                cost: MicroUsd(4),
            },
        ]))
        .unwrap();
        assert_eq!(s.spend.cost, MicroUsd(9));
        assert_eq!(s.spend.output_tokens, 2);
        assert_eq!(s.messages.len(), 2);
        assert_eq!(s.turns, 1);
    }

    #[test]
    fn missing_session_started_is_corrupt() {
        let err = project(&log(vec![responded(1, &[], spend(0, 0))])).unwrap_err();
        assert!(matches!(err, Error::CorruptLog { seq: 0, .. }));
        assert!(matches!(project(&[]), Err(Error::SessionNotFound(_))));
    }

    #[test]
    fn seq_gap_is_corrupt() {
        let events = vec![ev(0, started()), ev(2, EventKind::Unknown)];
        assert!(matches!(
            project(&events),
            Err(Error::CorruptLog { seq: 2, .. })
        ));
    }

    #[test]
    fn unknown_kinds_are_skipped() {
        let s = project(&log(vec![
            started(),
            EventKind::Unknown,
            EventKind::RunStarted {
                max_turns: 3,
                resumed: false,
            },
            EventKind::ToolApproval {
                call_id: "x".into(),
                approved: true,
                reason: String::new(),
            },
            EventKind::CapabilityDenied {
                call_id: "x".into(),
                tool: "write_file".into(),
                reason: "outside this node's write scope: b; allowed: a".into(),
            },
        ]))
        .unwrap();
        assert_eq!(s.messages.len(), 1);
        assert_eq!(s.next_seq, 5);
    }

    #[test]
    fn user_message_needs_assistant_last() {
        let msg = || EventKind::UserMessage {
            text: "more".into(),
        };
        let end = EventKind::RunEnded {
            reason: RunEndReason::Completed,
            detail: None,
        };
        let s = project(&log(vec![
            started(),
            responded(1, &[], spend(0, 0)),
            end,
            msg(),
        ]))
        .unwrap();
        assert_eq!(s.last_end, None);
        assert_eq!(s.messages.len(), 3);
        assert_eq!(s.messages[2], user_text_message("more"));

        assert!(matches!(
            project(&log(vec![started(), msg()])),
            Err(Error::CorruptLog { seq: 1, .. })
        ));
        assert!(matches!(
            project(&log(vec![
                started(),
                responded(1, &["a"], spend(0, 0)),
                msg()
            ])),
            Err(Error::CorruptLog { seq: 2, .. })
        ));
    }

    #[test]
    fn last_run_end_wins() {
        let end = |reason| EventKind::RunEnded {
            reason,
            detail: None,
        };
        let s = project(&log(vec![
            started(),
            end(RunEndReason::RateLimited),
            end(RunEndReason::Completed),
        ]))
        .unwrap();
        assert_eq!(s.last_end, Some(RunEndReason::Completed));
    }
}
