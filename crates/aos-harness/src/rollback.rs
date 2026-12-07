use std::collections::HashSet;

use aos_core::{Event, EventKind};
use aos_model::{ChatMessage, Part, Role};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RollbackPoint {
    pub seq: u64,
    pub checkpoint: Option<String>,
    pub needs_message: bool,
}

pub fn checkpoint_for(events: &[Event], seq: u64) -> Option<String> {
    let mut best: Option<(u64, u64, &str)> = None;
    for e in events {
        if let EventKind::Checkpoint { after_seq, commit } = &e.kind
            && *after_seq <= seq
            && best.is_none_or(|(a, s, _)| (*after_seq, e.seq) > (a, s))
        {
            best = Some((*after_seq, e.seq, commit.as_str()));
        }
    }
    best.map(|(_, _, c)| c.to_owned())
}

pub fn rollback_points(events: &[Event]) -> Vec<RollbackPoint> {
    let mut open: HashSet<String> = HashSet::new();
    let mut assistant_last = false;
    let mut out = Vec::new();
    for e in events {
        let candidate = match &e.kind {
            EventKind::RunStarted { .. }
            | EventKind::RunEnded { .. }
            | EventKind::Checkpoint { .. } => true,
            EventKind::UserMessage { .. } => {
                assistant_last = false;
                true
            }
            EventKind::ModelResponded { message, .. } => {
                open = serde_json::from_value::<ChatMessage>(message.clone())
                    .ok()
                    .filter(|m| m.role == Role::Assistant)
                    .map(|m| {
                        m.parts
                            .into_iter()
                            .filter_map(|p| match p {
                                Part::ToolCall { id, .. } => Some(id),
                                _ => None,
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                assistant_last = true;
                open.is_empty()
            }
            EventKind::ToolFinished { call_id, .. } => {
                let removed = open.remove(call_id);
                if removed && open.is_empty() {
                    assistant_last = false;
                }
                removed && open.is_empty()
            }
            _ => false,
        };
        if candidate && open.is_empty() {
            out.push(RollbackPoint {
                seq: e.seq,
                checkpoint: checkpoint_for(events, e.seq),
                needs_message: assistant_last,
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use aos_core::{RunEndReason, SessionId, Spend};
    use serde_json::json;

    fn log(kinds: Vec<EventKind>) -> Vec<Event> {
        kinds
            .into_iter()
            .enumerate()
            .map(|(i, kind)| Event {
                session: SessionId::new("s").unwrap(),
                seq: i as u64,
                at_unix_ms: 0,
                node: None,
                kind,
            })
            .collect()
    }

    fn run_started() -> EventKind {
        EventKind::RunStarted {
            max_turns: 5,
            resumed: false,
        }
    }

    fn responded(calls: &[&str]) -> EventKind {
        let mut parts = vec![json!({"type": "text", "text": "ok"})];
        for id in calls {
            parts.push(json!({"type": "tool_call", "id": id, "name": "t", "input": {}}));
        }
        EventKind::ModelResponded {
            turn: 1,
            message: json!({"role": "assistant", "parts": parts}),
            stop: "tool_use".into(),
            spend: Spend::default(),
            cost_known: true,
        }
    }

    fn tool_started(id: &str) -> EventKind {
        EventKind::ToolStarted {
            call_id: id.into(),
            name: "t".into(),
            input: json!({}),
        }
    }

    fn fin(id: &str) -> EventKind {
        EventKind::ToolFinished {
            call_id: id.into(),
            content: "ok".into(),
            is_error: false,
        }
    }

    fn cp(after_seq: u64, commit: &str) -> EventKind {
        EventKind::Checkpoint {
            after_seq,
            commit: commit.into(),
        }
    }

    fn seqs(points: &[RollbackPoint]) -> Vec<u64> {
        points.iter().map(|p| p.seq).collect()
    }

    #[test]
    fn points_after_each_kind() {
        let events = log(vec![
            EventKind::Unknown,
            run_started(),
            cp(1, "c1"),
            responded(&["a"]),
            tool_started("a"),
            fin("a"),
            cp(5, "c2"),
            responded(&[]),
            EventKind::RunEnded {
                reason: RunEndReason::Completed,
                detail: None,
            },
            EventKind::UserMessage {
                text: "more".into(),
            },
        ]);
        let points = rollback_points(&events);
        assert_eq!(seqs(&points), [1, 2, 5, 6, 7, 8, 9]);
        let needs: Vec<bool> = points.iter().map(|p| p.needs_message).collect();
        assert_eq!(needs, [false, false, false, false, true, true, false]);
        assert_eq!(points[0].checkpoint.as_deref(), Some("c1"));
        assert_eq!(points[2].checkpoint.as_deref(), Some("c2"));
        assert_eq!(points[6].checkpoint.as_deref(), Some("c2"));
    }

    #[test]
    fn no_point_inside_pending_group() {
        let events = log(vec![
            EventKind::Unknown,
            run_started(),
            responded(&["a", "b"]),
            tool_started("a"),
            fin("a"),
            cp(4, "c1"),
            tool_started("b"),
            fin("b"),
        ]);
        assert_eq!(seqs(&rollback_points(&events)), [1, 7]);
    }

    #[test]
    fn shell_executed_is_not_a_point() {
        let shell = |id: &str| EventKind::ShellExecuted {
            call_id: id.into(),
            record: aos_core::ShellRecord {
                command: "ls".into(),
                ..aos_core::ShellRecord::default()
            },
        };
        let events = log(vec![
            EventKind::Unknown,
            run_started(),
            responded(&["a", "b"]),
            tool_started("a"),
            shell("a"),
            fin("a"),
            tool_started("b"),
            shell("b"),
            fin("b"),
        ]);
        assert_eq!(seqs(&rollback_points(&events)), [1, 8]);
    }

    #[test]
    fn read_only_tool_keeps_earlier_checkpoint() {
        let events = log(vec![
            EventKind::Unknown,
            run_started(),
            cp(1, "c1"),
            responded(&["w"]),
            tool_started("w"),
            fin("w"),
            cp(5, "c2"),
            responded(&["r"]),
            tool_started("r"),
            fin("r"),
            cp(1, "late"),
        ]);
        assert_eq!(checkpoint_for(&events, 9).as_deref(), Some("c2"));
        assert_eq!(checkpoint_for(&events, 5).as_deref(), Some("c2"));
        assert_eq!(checkpoint_for(&events, 4).as_deref(), Some("late"));
        assert_eq!(checkpoint_for(&events, 0), None);
    }
}
