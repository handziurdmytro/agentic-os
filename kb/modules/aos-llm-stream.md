---
id: aos-llm-stream
type: module
title: aos-llm stream events and accumulation
summary: Typed StreamEvent/Delta decoding over SSE and Accumulator that rebuilds the MessageResponse a non-streaming call would return; chunking-invariant, unknown events kept or counted, errors typed.
tags: [module, llm, stream, sse]
related: [aos-llm, aos-llm-wire, adr-0008-own-sse-parser, forward-compatible-serde, api-thinking-blocks-model-bound, serde-error-text-quotes-values, api-known-block-malformed-fails-message]
sources: [crates/aos-llm/src/stream.rs::merge_usage, crates/aos-llm/src/stream.rs::StreamEvent, crates/aos-llm/src/stream.rs::Delta, crates/aos-llm/src/stream.rs::StreamEvent::from_sse, crates/aos-llm/src/stream.rs::Accumulator, crates/aos-llm/src/stream.rs::Accumulator::push, crates/aos-llm/src/stream.rs::Accumulator::finish, crates/aos-llm/src/stream.rs::Accumulator::ignored_deltas, crates/aos-llm/src/stream.rs::accumulate, crates/aos-llm/src/stream.rs::tests::citations_delta_appends_to_block, crates/aos-llm/tests/stream_fixtures.rs, crates/aos-llm/tests/stream_fixtures.rs::unterminated_final_event_is_incomplete, crates/aos-llm/tests/fixtures/sse/, tasks/T-0010.json, tasks/reports/T-0010.md, tasks/T-0021.json, tasks/reports/T-0021.md, tasks/T-0034.json, tasks/reports/T-0034.md]
status: active
confidence: verified
last_verified: 2026-12-04@4ab355f
---
# aos-llm stream events and accumulation

Parent: [aos-llm](aos-llm.md). Input is `sse::SseEvent` from the SSE parser (T-0003). Built by T-0010.
The harness (M2) streams every call, so the accumulated message must equal the non-streaming
response, including thinking blocks sent back later ([api-thinking-blocks-model-bound](../gotchas/api-thinking-blocks-model-bound.md)).

## Contract (verified by unit tests in `stream.rs` and `tests/stream_fixtures.rs`)
- `StreamEvent::from_sse` dispatches on the JSON `type`. Unknown event names become
  `StreamEvent::Unknown`; test: `unknown_event_and_block_kept`. Unknown events are skipped with
  `tracing::debug` and are not counted (source: `stream.rs` push, unknown-event arm).
- Unknown delta types get `tracing::warn` with the type name only and increment `ignored_deltas()`
  (u64). Test: `unknown_delta_ignored_and_counted`.
- Blocks are accumulated as raw `Value` and converted to `ContentBlock` once in `finish()`. Unknown
  block types stay as received. Test: `unknown_event_and_block_kept`.
- Text deltas append. Citations deltas push onto a `citations` array, in order, unchanged. A
  `citations_delta` without a `citation` field is `Delta::Unknown` and counted by `ignored_deltas()`.
  Test: `citations_delta_appends_to_block` (T-0021).
  Thinking and signature deltas set `thinking`/`signature` on the raw block. Test:
  `thinking_and_signature_deltas_applied`; fixture: `thinking_transcript_round_trips`.
- `input_json_delta` is buffered per index and parsed in `finish()` into `input`. Empty buffer gives
  `{}`. Invalid JSON gives `Error::Stream` naming the index and no serde text. Tests:
  `input_json_parsed_at_finish`, `empty_input_json_is_empty_object`, `invalid_tool_json_is_stream_error`.
- `MessageDelta.usage`: each non-null field overwrites the `message_start` usage field. Usage is
  cumulative, and a null must not reset a count to 0. Test: `message_delta_usage_overwrites` (stream.rs).
- Ordering is enforced: `content_block_start` index must equal the number of blocks so far; a delta
  for an unstarted block, a duplicate `message_start` or an event before it are `Error::Stream`
  (source only, no dedicated test).
- An `error` event returns `api_error(None, data, default meta)` from `push()`. Test:
  `error_event_returns_api_error`; fixture: `error_transcript_is_overloaded`.
- `merge_usage(&mut Usage, &Value)` (`pub(crate)`, T-0034) is the one cumulative `message_delta` usage
  rule: non-null fields overwrite, a non-object delta is a no-op, and a merged value that does not
  deserialize as `Usage` returns Err without changing the usage. The accumulator and
  `MessagesClient::stream` (settlement) both call it. Test: `bad_usage_merge_then_stop_keeps_reservation` (tests/messages.rs).
- `finish()` without `message_stop` gives `Error::Stream("incomplete stream")`. Test:
  `missing_message_stop_is_incomplete`.
- End of input: the SSE parser drops an event without a final blank line (SSE spec), so a transcript
  whose last `message_stop` is unterminated yields `Error::Stream` under every chunking. Test:
  `tests/stream_fixtures.rs::unterminated_final_event_is_incomplete` (T-0021); the untrimmed
  transcript in the same test succeeds, so the truncation is the cause.
- Chunking invariance: the five transcripts in `tests/fixtures/sse/` give the same message when fed
  whole, byte by byte and in 7-byte chunks. Tests: `tests/stream_fixtures.rs` (5 transcript tests
  plus the unterminated-end test).

## Serde exception
- `StreamEvent` holds `crate::Error` and does not derive Serialize/Deserialize. `Delta` does not
  either; it is internal decoding output. Both are exceptions to the rule in
  [forward-compatible-serde](../patterns/forward-compatible-serde.md). Deriving serde on `Delta` is possible; not done.

## Fixtures
- `tests/fixtures/sse/{text,tool_use,thinking,error_overloaded,unknown_events}.sse` are hand-written
  to the documented wire shape, not recorded. `*.expected.json` exists for text, tool_use, thinking
  and unknown_events. T-0015 adds a recorder ([gated-live-recording](../patterns/gated-live-recording.md));
  the hand-written files stay until an owner run and human review copy recordings in (not yet done as of 2026-11-30).
- The tool_use fixture splits an `input_json_delta` mid-token, so the buffering path is exercised.
