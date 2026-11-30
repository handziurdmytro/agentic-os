---
id: aos-llm-messages
type: module
title: aos-llm Messages client
summary: MessagesClient in aos-llm: create, stream, stream_to_message, count_tokens and three validating raw methods. Each call validates before I/O, forces stream on or off, sends the request's betas.
tags: [module, llm, messages, api]
related: [aos-llm, aos-llm-request, aos-llm-stream, aos-llm-transport, api-forced-tool-choice-rejected, api-advisor-pairing, adr-0003-own-anthropic-client, gated-live-recording, invariants]
sources: [crates/aos-llm/src/messages.rs::MessagesClient, crates/aos-llm/src/messages.rs::MessagesClient::count_tokens, crates/aos-llm/src/messages.rs::MessagesClient::create_raw, crates/aos-llm/src/messages.rs::MessagesClient::stream_raw, crates/aos-llm/src/messages.rs::MessagesClient::count_tokens_raw, crates/aos-llm/src/messages.rs::with_stream, crates/aos-llm/src/messages.rs::MessagesClient::redact_key, tasks/T-0028.json, crates/aos-llm/tests/messages.rs, crates/aos-llm/tests/fixtures/count_tokens/response.json, tasks/T-0012.json, tasks/reports/T-0012.md, tasks/T-0019.json, tasks/reports/T-0019.md]
status: active
confidence: verified
last_verified: 2026-11-30@944674b
---
# aos-llm Messages client

Responsibility: the Messages endpoints the harness, the context assembler (count_tokens budgets) and
the provider need, built on [aos-llm-transport](aos-llm-transport.md). Written by T-0012 (sonnet/medium);
the validate-bypass was closed by T-0019 (sonnet/medium, PASS, 2026-11-30).

## Invariants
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
  and the key is never returned. It does not send anything. Test: `transport::tests::redact_key_replaces_exact_value`.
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
- count_tokens removes keys by name from the serialized Value (`messages.rs::MessagesClient::count_tokens`).
  A new request field that count_tokens must not receive is sent unless it is added to that list.
  Detect: extend `count_tokens_body_has_no_max_tokens_or_stream` with the new key.
- count_tokens also rejects forced tool_choice (gotcha `api-forced-tool-choice-rejected`). The typed
  `ToolChoice` and `validate()` (see [aos-llm-request](aos-llm-request.md)) stop it before the call.

## Open items
- `HttpClient` and its `post_json` / `post_stream` / `get_stream` methods stay `pub` (`transport.rs`) until
  T-0030. The bypass is closed at `MessagesClient` only; a crate-internal caller can still reach them.
- `MessagesClient::new(http)` was added by T-0012; there is no other constructor.

## Decisions (cheap to reverse)
- 2026-11-30: `stream_to_message` loops over `stream()` with `stream::Accumulator` directly instead of a
  second decode path, so SSE errors have one mapping (`api_error(None, ..)`, see [aos-llm-stream](aos-llm-stream.md)).
- 2026-11-30: the raw methods take `&MessagesRequest` and call `validate()` themselves, so no caller can
  skip validation by choosing the raw path (T-0019).

## Status
T-0012 (2026-11-30): create, stream, stream_to_message and count_tokens; 7 wiremock tests
in `crates/aos-llm/tests/messages.rs` with fixtures in `tests/fixtures/messages/`, `sse/` and
`count_tokens/`. T-0019 (2026-11-30): three raw methods and four more wiremock tests (11 in total),
`http` private. Batches are in [aos-llm-batch](aos-llm-batch.md); the Messages endpoints are not yet used by the kernel.
