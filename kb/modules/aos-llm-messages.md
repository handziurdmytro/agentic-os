---
id: aos-llm-messages
type: module
title: aos-llm Messages client
summary: MessagesClient in aos-llm: create, stream, stream_to_message and count_tokens. Each call validates the request before I/O, forces stream on or off, and sends the request's betas.
tags: [module, llm, messages, api]
related: [aos-llm, aos-llm-request, aos-llm-stream, aos-llm-transport, api-forced-tool-choice-rejected, api-advisor-pairing, adr-0003-own-anthropic-client]
sources: [crates/aos-llm/src/messages.rs::MessagesClient, crates/aos-llm/src/messages.rs::MessagesClient::count_tokens, crates/aos-llm/src/messages.rs::with_stream, crates/aos-llm/tests/messages.rs, crates/aos-llm/tests/fixtures/count_tokens/response.json, tasks/T-0012.json, tasks/reports/T-0012.md]
status: active
confidence: verified
last_verified: 2026-11-30@eaaef9e
---
# aos-llm Messages client

Responsibility: the Messages endpoints the harness, the context assembler (count_tokens budgets) and
the provider need, built on [aos-llm-transport](aos-llm-transport.md). Written by T-0012 (sonnet/medium).
The code was reviewed PASS but not committed when this card was written (HEAD fa5e895); re-check
`last_verified` after the T-0012 commit.

## Invariants
- Validate before I/O: every method calls `MessagesRequest::validate()` first, so an invalid request
  never reaches the network. Test: `invalid_request_never_sent`.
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

## Open items (reviewer notes, T-0012, not blocking)
- `MessagesClient.http` is `pub` as the card asked, and `HttpClient::post_json` / `post_stream` are
  `pub` (`transport.rs`). A caller holding a client can post an unvalidated body with its own
  betas, which breaks the "validate before I/O" invariant. Untested. Follow-up: make the field
  private (or the transport methods `pub(crate)`) and add a test.
- Confirmed relevant by T-0014 (2026-11-30): `AnthropicProvider.messages` is also `pub`
  (`provider.rs`), so the same bypass also skips the provider's capability check and the
  `aos_model` validation. See [aos-llm-provider](aos-llm-provider.md) (open items).
- Confirmed relevant by T-0015 (2026-11-30): `examples/record_fixtures.rs::main` reads raw bodies through
  `provider.messages.http`, so the recorder depends on this pub field. If the field is closed, the recorder
  needs a sanctioned raw-bytes path first. See [gated-live-recording](../patterns/gated-live-recording.md).
- `MessagesClient::new(http)` was added by T-0012; there is no other constructor.

## Decisions (cheap to reverse)
- 2026-11-30: `stream_to_message` loops over `stream()` with `stream::Accumulator` directly instead of a
  second decode path, so SSE errors have one mapping (`api_error(None, ..)`, see [aos-llm-stream](aos-llm-stream.md)).
- 2026-11-30: `http` stays a `pub` field (card requirement); see the open item above.

## Status
T-0012 (2026-11-30, working tree): create, stream, stream_to_message and count_tokens; 7 wiremock tests
in `crates/aos-llm/tests/messages.rs` with fixtures in `tests/fixtures/messages/`, `sse/` and
`count_tokens/`. Batches are in [aos-llm-batch](aos-llm-batch.md); the Messages endpoints are not yet used by the kernel.
