---
id: aos-llm-messages
type: module
title: aos-llm Messages client
summary: MessagesClient in aos-llm: create, stream, stream_to_message, count_tokens and three validating raw methods. Each call validates before I/O, forces stream on or off, sends the request's betas.
tags: [module, llm, messages, api]
related: [aos-llm, aos-llm-request, aos-llm-stream, aos-llm-transport, api-forced-tool-choice-rejected, api-advisor-pairing, adr-0003-own-anthropic-client, gated-live-recording, invariants]
sources: [crates/aos-llm/src/messages.rs::MessagesClient, crates/aos-llm/src/messages.rs::MessagesClient::reserve, crates/aos-llm/src/messages.rs::count_input_tokens, crates/aos-llm/tests/messages.rs, crates/aos-llm/src/messages.rs::Settle, crates/aos-llm/src/stream.rs::merge_usage, crates/aos-llm/src/messages.rs::MessagesClient::stream, tasks/T-0034.json, tasks/reports/T-0034.md, tasks/T-0032.json, tasks/reports/T-0032.md, crates/aos-llm/src/messages.rs::MessagesClient::count_tokens, crates/aos-llm/src/messages.rs::MessagesClient::create_raw, crates/aos-llm/src/messages.rs::MessagesClient::stream_raw, crates/aos-llm/src/messages.rs::MessagesClient::count_tokens_raw, crates/aos-llm/src/messages.rs::outgoing, crates/aos-llm/src/cost.rs::fitting_max_tokens, crates/aos-llm/src/messages.rs::MessagesClient::redact_key, tasks/T-0028.json, crates/aos-llm/tests/messages.rs, crates/aos-llm/tests/fixtures/count_tokens/response.json, tasks/T-0012.json, tasks/reports/T-0012.md, tasks/T-0019.json, tasks/reports/T-0019.md]
status: active
confidence: verified
last_verified: 2026-12-04@4ab355f
---
# aos-llm Messages client

Responsibility: the Messages endpoints the harness, the context assembler (count_tokens budgets) and
the provider need, built on [aos-llm-transport](aos-llm-transport.md). Written by T-0012 (sonnet/medium);
the validate-bypass was closed by T-0019 (sonnet/medium, PASS, 2026-11-30).

## Invariants
- Constructor takes the run's ledger: `MessagesClient::new(http, Arc<SpendLedger>)` is the only
  constructor (T-0032). The ledger is shared by every adapter of one run (ADR-0011).
- Spend guard on every billed method (`create`, `stream`, `stream_to_message`, `create_raw`,
  `stream_raw`), via the private `reserve` in this order: `validate`; output-only pre-check at
  `min(max_tokens, MIN_CLAMPED_MAX_TOKENS 2048)` against `ledger.remaining()` (`BudgetExceeded` with no I/O);
  `count_input_tokens` (POST count_tokens, free, not rate-counted); `cost::fitting_max_tokens` against
  `ledger.headroom()` (the request remainder or the open attempt scope's, whichever is smaller) picks
  the largest `max_tokens` >= 2048 whose worst case fits, else keeps the request's value so `reserve`
  refuses as before; `UnknownPrice` or `InvalidRequest` refuses the send; `ledger.reserve` of the
  worst case at that `max_tokens`; then the POST with only `max_tokens` lowered (debug log on a clamp).
  A clamped reply that stops on `max_tokens` is an ordinary `max_tokens` stop for the harness.
  (tests: crates/aos-llm/tests/messages.rs::call_over_the_budget_is_sent_with_lowered_max_tokens,
  attempt_scope_lowers_max_tokens_and_settles_on_usage, call_whose_floor_does_not_fit_is_refused_before_the_message,
  attempt_scope_refusal_below_the_floor_marks_the_scope, floor_output_over_the_remaining_budget_sends_nothing, 2026-12-14)
  Then the POST. HttpClient retries reuse that one reservation. Tests: `over_cap_request_sends_nothing`
  (0 requests), `over_cap_after_count_sends_no_message` (one count_tokens, no POST /v1/messages),
  `retries_reuse_one_reservation`.
- Settlement: `create` settles to `cost::cost(req.model, usage, Standard)` unless the request has an
  advisor tool, which stays at the full reservation. Any error after the reservation keeps it.
  Tests: `create_settles_to_actual_cost`, `error_keeps_reservation`.
- Streams (T-0034): `stream` moves the reservation into the returned stream's state (`Settle`). It
  settles on `message_stop` only after a `message_delta` with usage, using the merged usage from
  `stream::merge_usage`, and not for advisor requests. Any `Err` item, `error` event, failed merge,
  delta before start or second start poisons it (drops it unsettled). A stream without `message_stop`
  or dropped early keeps the full reservation. Pattern: [settle-on-clean-completion](../patterns/settle-on-clean-completion.md).
  Tests: `stream_settles_on_message_stop`, `stream_to_message_settles`, `stream_error_keeps_reservation`,
  `stream_dropped_early_keeps_reservation`, and the inline-body `*_then_stop_keeps_reservation` tests.
  `stream_raw` keeps the full reservation (raw bytes are not parsed).
- `count_tokens` and `count_tokens_raw` are unguarded and do not touch the ledger. `count_input_tokens`
  is `pub(crate)` and reused by the batch client (T-0033).
- Validate before I/O: every method, typed or raw, calls `MessagesRequest::validate()` first, so an
  invalid request never reaches the network. Tests: `invalid_request_never_sent`,
  `raw_methods_validate_before_io` (all three raw methods return `Error::InvalidRequest`, 0 requests received).
- The `http` field is private (`messages.rs`, `MessagesClient`). A `compile_fail,E0616` doctest on the
  type proves that `c.http` cannot be reached from outside the crate. Callers reach the wire only through
  these methods, so nobody can post an unvalidated body with its own betas.
- Raw methods, for callers that need the wire bytes (the fixture recorder):
  `create_raw` returns the response as `serde_json::Value` with stream off (test
  `create_raw_returns_body_verbatim`); `stream_raw` returns the undecoded SSE bytes with `"stream": true`
  (test `stream_raw_returns_sse_bytes_with_stream_on`); `count_tokens_raw` returns the count_tokens
  response as a `Value` and omits max_tokens, stream and metadata (test `count_tokens_raw_omits_max_tokens`).
- `redact_key(text)` (T-0028) delegates to `HttpClient::redact_key`: the exact key value becomes `<api-key>`
  and the key is never returned. It does not send anything. The delegate's behaviour (every whole occurrence replaced, partial prefix kept) is pinned by `transport::tests::redact_key_replaces_exact_value`, which calls `HttpClient` directly. The wrapper is pinned only by `examples/record_fixtures.rs::tests::redact_removes_unprefixed_key`, which calls `MessagesClient::redact_key`.
  Typed and raw siblings share the body builders (`count_tokens_body`, `count_tokens_json`), so they cannot drift.
- Betas come from the request: every method passes `req.required_betas()` to the transport, so the
  advisor header cannot be forgotten. Test: `advisor_request_sends_beta_header`. Rules: gotcha `api-advisor-pairing`.
- The method forces the stream flag; callers do not set it. `create` omits `stream` (test asserts
  `body["stream"] != true`); `stream` and `stream_to_message` send `stream: true`. Test: `create_non_streaming_returns_response`,
  `stream_to_message_accumulates_fixture`.
- count_tokens body is the serialized request minus `max_tokens`, `stream` and `metadata`, and the
  response is `{"input_tokens": n}` read as u64. Test: `count_tokens_body_has_no_max_tokens_or_stream`,
  `count_tokens_returns_input_tokens`.
- A mid-stream `error` event is returned as `Error::Api`: `stream_to_message` folds events with
  `stream::Accumulator::push`, which propagates the error. Test: `stream_error_event_is_api_error`.
- A serialization failure in count_tokens becomes `Error::decode("count_tokens request", ..)`, which
  holds no serde text (see [aos-llm](aos-llm.md), T-0018). Test: `error::tests::decode_display_has_no_value`
  (not a messages test).
- `stream()` returns `impl Stream + use<>`: the stream owns the byte stream and borrows neither the
  client nor the request (inferred from the signature; untested).

## Maintenance
- Every billed call makes two HTTP requests: count_tokens, then POST /v1/messages. Wiremock tests must
  mount the count_tokens fixture (shared helper `mount_count_tokens` in `tests/messages.rs`) and read
  received requests by path (`requests_to`). See gotcha `billed-call-sends-count-tokens-first`.
- A hand-built advisor request must set `max_uses` and `max_tokens`. `to_wire` sets 3 and 2048
  (`convert.rs::ADVISOR_MAX_USES` / `ADVISOR_MAX_TOKENS`), but `worst_case` refuses a bare advisor as
  `InvalidRequest`. Test for the limits on the wire: `convert::tests::advisor_maps_to_advisor_tool_and_beta`.
- count_tokens removes keys by name from the serialized Value (`messages.rs::MessagesClient::count_tokens`).
  A new request field that count_tokens must not receive is sent unless it is added to that list.
  Detect: extend `count_tokens_body_has_no_max_tokens_or_stream` with the new key.
- count_tokens also rejects forced tool_choice (gotcha `api-forced-tool-choice-rejected`). The typed
  `ToolChoice` and `validate()` (see [aos-llm-request](aos-llm-request.md)) stop it before the call.

## Open items
- Closed by T-0030: `HttpClient` request methods are `pub(crate)`, so only `MessagesClient` (and the
  batch client, guarded since T-0033) can send.
- Batch submissions are guarded by the same ledger since T-0033 (see [aos-llm-batch](aos-llm-batch.md)).
- Open (T-0034 follow-up): a stream test for the advisor exclusion (an advisor stream with usage must
  keep the full reservation) and a truncated-stream test (body ends mid-event, no `message_stop`).
  Neither is covered by a test yet.
- Open (T-0034): advisor iterations are not priced, so advisor streams stay at the full reservation (ADR-0011).

## Decisions (cheap to reverse)
- 2026-11-30: `stream_to_message` loops over `stream()` with `stream::Accumulator` directly instead of a
  second decode path, so SSE errors have one mapping (`api_error(None, ..)`, see [aos-llm-stream](aos-llm-stream.md)).
- 2026-11-30: the raw methods take `&MessagesRequest` and call `validate()` themselves, so no caller can
  skip validation by choosing the raw path (T-0019).

## Status
T-0034 (2026-11-30, review, opus/high after one sonnet/medium FAIL): stream settlement and poisoning, four card tests and four inline-body tests in `tests/messages.rs`.
T-0032 (2026-11-30, review): constructor takes `Arc<SpendLedger>`, guard on all five billed methods;
six new tests in `tests/messages.rs`, 17 tests pass with `cargo test -p aos-llm --test messages`.
T-0012 (2026-11-30): create, stream, stream_to_message and count_tokens; 7 wiremock tests
in `crates/aos-llm/tests/messages.rs` with fixtures in `tests/fixtures/messages/`, `sse/` and
`count_tokens/`. T-0019 (2026-11-30): three raw methods and four more wiremock tests (11 in total),
`http` private. Batches are in [aos-llm-batch](aos-llm-batch.md); the Messages endpoints are not yet used by the kernel.
