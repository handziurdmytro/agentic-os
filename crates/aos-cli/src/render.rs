use aos_core::{Event, EventKind, MicroUsd, RunEndReason};
use aos_harness::RunOutcome;

const MAX_LINE_CHARS: usize = 200;

pub fn format_usd(amount: MicroUsd) -> String {
    let dollars = amount.0 / 1_000_000;
    let micros = amount.0 % 1_000_000;
    format!("${dollars}.{micros:06}")
}

pub fn render_event(ev: &Event, remaining: MicroUsd) -> Option<String> {
    match &ev.kind {
        EventKind::ModelResponded {
            turn,
            spend,
            cost_known,
            ..
        } => {
            let cost = if *cost_known {
                format!("cost {}", format_usd(spend.cost))
            } else {
                "cost unpriced".to_string()
            };
            Some(format!(
                "turn {turn}: in {} out {} cache r {} w {}, {cost}, remaining {}",
                spend.input_tokens,
                spend.output_tokens,
                spend.cache_read_tokens,
                spend.cache_write_tokens,
                format_usd(remaining)
            ))
        }
        EventKind::ToolStarted { name, input, .. } => Some(format!(
            "  -> {name} {}",
            truncate_chars(&input.to_string(), MAX_LINE_CHARS)
        )),
        EventKind::ToolApproval { approved, .. } => Some(format!(
            "  approval: {}",
            if *approved { "allowed" } else { "denied" }
        )),
        EventKind::ToolFinished {
            content,
            is_error: true,
            ..
        } => {
            let first = content.lines().next().unwrap_or("");
            Some(format!(
                "  tool error: {}",
                truncate_chars(first, MAX_LINE_CHARS)
            ))
        }
        EventKind::RunEnded { reason, detail } => Some(match detail {
            Some(detail) => format!("run ended: {}: {detail}", reason_name(*reason)),
            None => format!("run ended: {}", reason_name(*reason)),
        }),
        EventKind::CapabilityDenied { tool, reason, .. } => Some(format!(
            "  capability denied: {tool}: {}",
            truncate_chars(reason, MAX_LINE_CHARS)
        )),
        EventKind::Decided {
            question,
            backend,
            value,
            probability,
            cost,
        } => Some(format!(
            "  decide {question} via {backend}: {} (p {probability:.2}), cost {}",
            value.get("value").unwrap_or(value),
            format_usd(*cost)
        )),
        _ => None,
    }
}

pub fn render_outcome(outcome: &RunOutcome, remaining: MicroUsd) -> String {
    let mut text = format!(
        "reason: {}\nturns: {}\nspend: {}\nremaining: {}",
        reason_name(outcome.reason),
        outcome.turns,
        format_usd(outcome.spend.cost),
        format_usd(remaining)
    );
    if let Some(final_text) = &outcome.final_text {
        text.push('\n');
        text.push_str(final_text);
    }
    text
}

fn reason_name(reason: RunEndReason) -> &'static str {
    match reason {
        RunEndReason::Completed => "completed",
        RunEndReason::TurnLimit => "turn_limit",
        RunEndReason::BudgetExceeded => "budget_exceeded",
        RunEndReason::RateLimited => "rate_limited",
        RunEndReason::ModelStopped => "model_stopped",
        RunEndReason::Error => "error",
        RunEndReason::Cancelled => "cancelled",
        RunEndReason::Unknown => "unknown",
    }
}

pub(crate) fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let kept: String = text.chars().take(max.saturating_sub(3)).collect();
    format!("{kept}...")
}

#[cfg(test)]
mod tests {
    use super::*;
    use aos_core::{EventKind, SessionId, Spend};

    fn turn_event(cost_known: bool) -> Event {
        Event {
            session: SessionId::new("s1").unwrap(),
            seq: 3,
            at_unix_ms: 0,
            node: None,
            kind: EventKind::ModelResponded {
                turn: 2,
                message: serde_json::json!({"role": "assistant", "content": []}),
                stop: "end_turn".to_string(),
                spend: Spend {
                    cost: MicroUsd(12_345),
                    input_tokens: 100,
                    cache_write_tokens: 7,
                    cache_read_tokens: 50,
                    output_tokens: 20,
                },
                cost_known,
            },
        }
    }

    #[test]
    fn usd_formats_with_integer_math() {
        assert_eq!(format_usd(MicroUsd(12_345)), "$0.012345");
        assert_eq!(format_usd(MicroUsd(0)), "$0.000000");
        assert_eq!(format_usd(MicroUsd(5_000_000)), "$5.000000");
        assert_eq!(format_usd(MicroUsd(1_234_567_890)), "$1234.567890");
    }

    #[test]
    fn model_turn_line_shows_spend_and_remaining() {
        let line = render_event(&turn_event(true), MicroUsd(4_987_655)).unwrap();
        assert_eq!(
            line,
            "turn 2: in 100 out 20 cache r 50 w 7, cost $0.012345, remaining $4.987655"
        );
    }

    #[test]
    fn capability_denied_is_shown() {
        let ev = Event {
            session: SessionId::new("s1").unwrap(),
            seq: 4,
            at_unix_ms: 0,
            node: None,
            kind: EventKind::CapabilityDenied {
                call_id: "c1".into(),
                tool: "write_file".into(),
                reason: "outside this node's write scope: src/b.rs; allowed: src/a.rs".into(),
            },
        };
        assert_eq!(
            render_event(&ev, MicroUsd(0)).unwrap(),
            "  capability denied: write_file: outside this node's write scope: src/b.rs; allowed: src/a.rs"
        );
    }

    #[test]
    fn unpriced_turn_says_unpriced() {
        let line = render_event(&turn_event(false), MicroUsd(0)).unwrap();
        assert!(line.contains("cost unpriced"), "{line}");
        assert!(!line.contains("$0.012345"), "{line}");
    }
}
