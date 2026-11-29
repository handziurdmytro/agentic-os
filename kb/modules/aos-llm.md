---
id: aos-llm
type: module
title: aos-llm
summary: Typed Anthropic Messages client: SSE, tools, cache control, effort, advisor, batch, count_tokens, retries, typed errors, cost accounting. Seam: ModelProvider.
tags: [module, llm]
related: [adr-0003-own-anthropic-client, adr-0006-structured-output-over-forced-tools, api-forced-tool-choice-rejected, api-thinking-config-per-model]
sources: [crates/aos-llm/src/lib.rs, crates/aos-llm/src/error.rs, crates/aos-llm/Cargo.toml, crates/aos-llm/src/types/content.rs::ContentBlock, crates/aos-llm/src/types/response.rs::Usage, crates/aos-llm/src/types/cache.rs::CacheControl, crates/aos-llm/src/types/cache.rs::CacheTtl, crates/aos-llm/src/sse.rs::SseParser, crates/aos-llm/src/sse.rs::events, crates/aos-llm/src/model.rs::Model, crates/aos-llm/src/config.rs::GenerationConfig, crates/aos-llm/src/schema.rs::json_schema_for, crates/aos-llm/src/api_error.rs::ResponseMeta, crates/aos-llm/src/api_error.rs::api_error, crates/aos-llm/src/retry.rs::RetryPolicy, tasks/T-0001.json, tasks/T-0002.json, tasks/T-0003.json, tasks/T-0004.json, tasks/T-0005.json, tasks/T-0017.json]
status: active
confidence: verified
last_verified: 2026-11-30@05b3ea0
---
# aos-llm

Seam: the model seam is `aos_model::ModelProvider` (ADR-0009, crates/aos-model/src/provider.rs). aos-llm is its Anthropic adapter; it still has a placeholder `ModelProvider` in `crates/aos-llm/src/lib.rs` until T-0014 implements the aos-model trait.

## Depends on
- aos-core — BoxFuture, Tier/Effort, MicroUsd
- reqwest 0.13 (features json, stream, rustls), tokio (time), futures-util, bytes, schemars 1.x, tracing, fastrand
- serde_json — raw Value passthrough for unknown fields

## Error vocabulary (T-0001, verified)
- `crates/aos-llm/src/error.rs::Error` is `#[non_exhaustive]`; `Result<T>` is its alias. Later
  cards must not add variants without a card that owns error.rs.
- `Error::is_retryable` is the only retry rule. Api: `ApiError.should_retry` if set (the
  `x-should-retry` header), else true for kinds RateLimit/Overloaded/Api or status 408/409/429/>=500.
  Transport: timeout or connect. Everything else false. Tests: `error::tests::*` (6 cases).
- `ApiErrorKind::from_type` passes unknown `type` strings through as `Other(raw)`; `as_str` round-trips.
- Display of `ApiError` prints kind, status, message and request_id only (no headers, no key) — inferred
  from `error.rs::ApiError` Display impl; no test yet.
- Error enums do not derive Serialize/Deserialize (they carry sources); see invariant I5.

## Wire types (T-0002, verified by unit tests in `types::`)
- `ContentBlock` deserializes via `serde_json::Value`, dispatching on `type`: text, image, tool_use,
  tool_result are typed; thinking and redacted_thinking are `RawBlock`; every other type is
  `Unknown(RawBlock)`. `crates/aos-llm/src/types/content.rs::ContentBlock`. Raw blocks serialize as
  received. Tests: `content::tests::thinking_blocks_round_trip_unchanged`, `unknown_block_kept_as_raw_value`.
- Typed blocks keep unknown fields in `extra` (flatten); test: `content::tests::unknown_fields_on_typed_block_preserved`.
- `Message.content` accepts a plain string (becomes one Text block) and always serializes as an array;
  test: `content::tests::string_content_becomes_text_block`.
- `Role::Unknown` and `StopReason::Unknown` absorb unknown strings (`#[serde(other)]`); test:
  `response::tests::stop_reason_refusal_and_unknown`. `CacheKind::Unknown` does the same for `cache_control.type`.
- `Usage.prompt_tokens()` = input + cache_creation + cache_read. Null or missing cache counters read as 0.
  Test: `response::tests::usage_cache_creation_breakdown`.
- T-0017 (verified by tests): `CacheTtl::Unknown` + `is_sendable` on `CacheTtl`/`CacheControl`; malformed
  text/image/tool_use/tool_result blocks fall back to raw (gotchas `api-known-block-malformed-fails-message`,
  `serde-error-text-quotes-values`). Open: an echoed unknown ttl re-serializes as `"Unknown"`; guard with `is_sendable`.
- Fixtures: `crates/aos-llm/tests/fixtures/messages/response_{text,tool_use,thinking,refusal,unknown}.json`,
  loaded with `include_str!`. Hand-written, not captured from the live API.

## SSE parser (T-0003, verified by unit tests and source reading)
- Independent of Messages types: `sse.rs::SseParser` returns `SseEvent { event, data }` as plain
  strings. `ping`, `error` and unknown event names get no special treatment here; tests:
  `sse::tests::error_event_passed_through`, `sse::tests::unknown_event_type_passed_through`.
- Split invariance: any chunking of the same bytes yields the same events. Helper
  `sse::tests::assert_split_invariant` checks whole input, 1-byte and uneven splits.
- Line endings: LF, CRLF and lone CR. A CR sets `skip_lf` so an LF in the next chunk is swallowed
  (no pending-CR buffer). Test: `sse::tests::crlf_lf_and_cr_line_endings`,
  `sse::tests::cr_at_chunk_boundary_then_lf`.
- Bytes are buffered until a line is complete, then decoded as UTF-8; invalid UTF-8 is
  `Error::Stream`. Test: `sse::tests::utf8_code_point_split_across_chunks`, `invalid_utf8_is_stream_error`.
- Dispatch only on a blank line. Multiple `data` lines join with `\n`. An event without data lines
  is not dispatched. Empty or missing `event` becomes `"message"`. `id` and `retry` are ignored.
  Field line without `:` has empty value. Tests: `multi_line_data_joined_with_newline`, `ping_and_comment_lines`.
- `finish(self)` is a no-op by design: an unterminated trailing event is never dispatched.
  Test: `sse::tests::unterminated_event_at_eof_dropped`.
- `sse::events(stream)` adapts `Stream<Item = Result<Bytes>>`; it ends after the first error item
  (source: `sse.rs::events`, `done` flag). Test: `sse::tests::byte_stream_adapter_yields_events`.
- No auto-reconnect anywhere in the parser (ADR-0008); a dropped stream is the caller's error to handle.

## Model, request config, schema (T-0004, verified by unit tests)
- `model.rs::Model` is `#[non_exhaustive]`, serialized as the id string; ids outside the five known
  ones become `Other(String)` unchanged. `from(Tier)` maps the ladder (Haiku/Sonnet/Opus/Fable).
  `default_effort()`: Opus and Haiku medium, Sonnet, Fable and Mythos high, Other none. Tests: `model::tests::*`.
- `config.rs::GenerationConfig` has private fields and is built only by `new(&Model, Effort, ThinkingMode)`.
  Per-model rules are in the gotcha `api-thinking-config-per-model`. It is `#[serde(try_from)]`, so an
  invalid combination cannot be read back either. The deserialize check is only the rule common to all
  models (BetweenTools and Disabled need effort <= High). Test: `config::tests::deserialize_rejects_invalid_combo`.
- Effort is always sent explicitly (`effort_always_serialized`). `budget_tokens`, `temperature`, `top_p`
  and `top_k` do not exist in the types (see `api-sampling-and-prefill-removed`).
- Request-side enums (`OutputFormat`, `ThinkingParam`, `ThinkingMode`, `ThinkingDisplay`) are
  `#[non_exhaustive]` with no `Unknown` variant, by design (pattern `forward-compatible-serde`).
- `schema.rs::json_schema_for<T>` strips `$schema` and closes objects; shared with tools (T-0006).
  See gotcha `schema-closing-skips-literal-values`.

## API error mapping and retry policy (T-0005, pure, verified by unit tests)
- `api_error.rs::api_error(status, body, meta)` builds `Error::Api`. A body shaped
  `{"error":{"type":str,"message":str}}` is used as is; the top-level `"type":"error"` is not checked.
  Any other body (including SSE `error` events, where status is None) falls back to a kind derived from
  the status, with the body as message (lossy UTF-8, at most 512 bytes). Status None without a
  structured body gives `Other("unknown")`. Tests: `api_error::tests::parses_error_body_type_and_message`,
  `api_error::tests::non_json_body_falls_back_to_status`, `api_error::tests::unknown_error_type_passes_through`.
- `ResponseMeta::from_headers` reads `request-id`, `retry-after-ms` (preferred), `retry-after` (seconds;
  HTTP-date ignored) and `x-should-retry`. Unparseable or negative values are ignored, never errors.
  Test: `api_error::tests::headers_request_id_retry_after_should_retry`, `retry_after_ms_preferred_over_seconds`.
- `retry.rs::RetryPolicy::next_delay(attempt, err, rng)` (0-based retry number) returns None when the
  error is not retryable, `attempt >= max_retries`, or the server `retry-after` exceeds `max_retry_after`.
  That last None means the caller (router/kernel) decides; a worker must not sleep for it.
  Tests: `retry::tests::retry_after_above_cap_stops`, `non_retryable_error_stops`, `max_retries_respected`.
- Without a server `retry-after`, the delay is full jitter: uniform in `[0, min(max_delay, base_delay * 2^attempt)]`,
  inclusive, using an injected `fastrand::Rng`. Overflow clamps to `max_delay`. Tests:
  `retry::tests::full_jitter_bounded_by_exponential_cap`, `seeded_rng_is_deterministic`.
- Defaults: `max_retries` 2, `base_delay` 500 ms, `max_delay` 30 s, `max_retry_after` 60 s.
- Open: no code routes SSE `error` events through `api_error(None, ..)` yet; that wiring belongs to
  the stream or transport card.

## Invariants
- API key only from ANTHROPIC_API_KEY, never logged (I1) (check: M1 card)
- Unknown fields/variants deserialize (I3) (check: M1 cards, fixture tests)
- No real API calls in tests (I2) (check: wiremock fixtures, M1)

## Status
M0: trait + placeholder MessageRequest/MessageResponse (raw JSON). T-0001 (done 2026-11-29): deps,
module skeleton (19 empty `//!` files), error vocabulary. Placeholders still in lib.rs until T-0014.
T-0002: wire types (see above). T-0003 (2026-11-29): SSE parser and byte-stream adapter (see SSE section).
T-0005 (2026-11-29): API error mapping and retry policy (see section above). T-0017 (2026-11-29): forward-compat fixes (see wire types). Transport (T-0011) not yet wired.

## Decisions (cheap to reverse)
- 2026-11-29: crate-local `Error` is `#[non_exhaustive]` with an M0 `Unimplemented` variant; T-0014 removes it.
- 2026-11-29: reqwest 0.13 TLS feature is named `rustls` (`default-tls` maps to it too); verified via cargo info in T-0001.
