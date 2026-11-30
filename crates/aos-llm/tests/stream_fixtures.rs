//! SSE transcripts through `SseParser` + `Accumulator`, with three chunkings that must agree.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use aos_llm::sse::SseParser;
use aos_llm::stream::{Accumulator, StreamEvent};
use aos_llm::types::response::MessageResponse;
use aos_llm::{ApiErrorKind, Error, Result};
use serde_json::Value;

const TEXT: &str = include_str!("fixtures/sse/text.sse");
const TOOL_USE: &str = include_str!("fixtures/sse/tool_use.sse");
const THINKING: &str = include_str!("fixtures/sse/thinking.sse");
const ERROR: &str = include_str!("fixtures/sse/error_overloaded.sse");
const UNKNOWN: &str = include_str!("fixtures/sse/unknown_events.sse");

fn run(transcript: &str, chunk: usize) -> Result<(MessageResponse, u64)> {
    let mut parser = SseParser::new();
    let mut acc = Accumulator::new();
    for part in transcript.as_bytes().chunks(chunk) {
        for sse in parser.push(part)? {
            acc.push(StreamEvent::from_sse(&sse)?)?;
        }
    }
    parser.finish();
    let ignored = acc.ignored_deltas();
    Ok((acc.finish()?, ignored))
}

/// Whole, byte by byte, and 7-byte chunks; all must agree.
fn run_all(transcript: &str) -> Vec<Result<(MessageResponse, u64)>> {
    [transcript.len().max(1), 1, 7]
        .into_iter()
        .map(|n| run(transcript, n))
        .collect()
}

fn expect_ok(transcript: &str, expected: &str) -> (MessageResponse, u64) {
    let want: Value = serde_json::from_str(expected).unwrap();
    let mut results = run_all(transcript).into_iter();
    let first = results.next().unwrap().unwrap();
    assert_eq!(serde_json::to_value(&first.0).unwrap(), want);
    for r in results {
        assert_eq!(r.unwrap(), first);
    }
    first
}

#[test]
fn text_transcript() {
    expect_ok(TEXT, include_str!("fixtures/sse/text.expected.json"));
}

#[test]
fn tool_use_transcript() {
    expect_ok(
        TOOL_USE,
        include_str!("fixtures/sse/tool_use.expected.json"),
    );
}

#[test]
fn thinking_transcript_round_trips() {
    let (msg, _) = expect_ok(
        THINKING,
        include_str!("fixtures/sse/thinking.expected.json"),
    );
    let again: MessageResponse =
        serde_json::from_value(serde_json::to_value(&msg).unwrap()).unwrap();
    assert_eq!(again, msg);
}

#[test]
fn error_transcript_is_overloaded() {
    for r in run_all(ERROR) {
        match r {
            Err(Error::Api(e)) => {
                assert_eq!(e.kind, ApiErrorKind::Overloaded);
                assert_eq!(e.message, "Overloaded");
            }
            other => panic!("expected overloaded API error, got {other:?}"),
        }
    }
}

#[test]
fn unterminated_final_event_is_incomplete() {
    let trimmed = TEXT.trim_end_matches('\n');
    assert!(trimmed.ends_with(r#"data: {"type":"message_stop"}"#));
    expect_ok(TEXT, include_str!("fixtures/sse/text.expected.json"));
    for r in run_all(trimmed) {
        assert!(matches!(r, Err(Error::Stream(_))), "{r:?}");
    }
}

#[test]
fn unknown_events_transcript() {
    let (_, ignored) = expect_ok(
        UNKNOWN,
        include_str!("fixtures/sse/unknown_events.expected.json"),
    );
    assert_eq!(ignored, 2);
}
