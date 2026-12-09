---
id: aos-llm
type: module
title: aos-llm
summary: Typed Anthropic Messages client: SSE, tools, cache control, effort, advisor, batch, count_tokens, retries, typed errors, cost accounting. Seam: ModelProvider.
tags: [module, llm]
related: [adr-0003-own-anthropic-client, adr-0004-routing-ladder, aos-llm-transport, adr-0006-structured-output-over-forced-tools, api-forced-tool-choice-rejected, api-thinking-config-per-model, aos-llm-wire, api-advisor-pairing, aos-llm-request, aos-llm-stream, aos-llm-batch, aos-llm-messages, aos-llm-provider, aos-model, adr-0009-provider-neutral-model-seam]
sources: [crates/aos-llm/src/lib.rs, crates/aos-llm/tests/ladder.rs, tasks/T-0025.json, crates/aos-llm/src/advisor.rs, crates/aos-llm/src/advisor.rs::validate_pair, crates/aos-llm/src/advisor.rs::AdvisorTool, crates/aos-llm/src/advisor.rs::advice_is_encrypted, tasks/T-0007.json, claude-code-bundle-tool-use-concepts, crates/aos-llm/src/error.rs, crates/aos-llm/src/error.rs::DecodeCategory, crates/aos-llm/src/error.rs::Error::decode, crates/aos-llm/Cargo.toml, crates/aos-llm/src/types/content.rs::ContentBlock, crates/aos-llm/src/types/response.rs::Usage, crates/aos-llm/src/types/cache.rs::CacheControl, crates/aos-llm/src/types/cache.rs::CacheTtl, crates/aos-llm/src/sse.rs::SseParser, crates/aos-llm/src/sse.rs::events, crates/aos-llm/src/model.rs::Model, crates/aos-llm/src/config.rs::GenerationConfig, crates/aos-llm/src/schema.rs::json_schema_for, crates/aos-llm/src/tools.rs::ToolChoice, crates/aos-llm/src/api_error.rs::ResponseMeta, crates/aos-llm/src/api_error.rs::api_error, crates/aos-llm/src/retry.rs::RetryPolicy, tasks/T-0001.json, tasks/T-0002.json, tasks/T-0003.json, tasks/T-0004.json, tasks/T-0005.json, tasks/T-0006.json, tasks/T-0017.json, tasks/T-0018.json, crates/aos-llm/src/cost.rs::cost, crates/aos-llm/src/cost.rs::spend, crates/aos-llm/src/cost.rs::worst_case, crates/aos-llm/src/cost.rs::input_ceiling, tasks/T-0031.json, docs/ARCHITECTURE.md, tasks/T-0008.json, crates/aos-llm/src/types/request.rs::MessagesRequest, tasks/T-0009.json, crates/aos-llm/src/provider.rs::AnthropicProvider, tasks/T-0014.json, crates/aos-llm/examples/record_fixtures.rs, tasks/T-0015.json, tasks/T-0019.json]
status: active
confidence: verified
last_verified: 2026-12-04@4ab355f
---
# aos-llm

Seam: `aos_model::ModelProvider` (ADR-0009, crates/aos-model/src/provider.rs). aos-llm is its Anthropic adapter, `AnthropicProvider`, described in [aos-llm-provider](aos-llm-provider.md). T-0014 removed the M0 placeholders (`MessageRequest`, aos-llm's own trait) and re-exports the public API at the crate root.

## Depends on
- aos-core — BoxFuture, Tier/Effort, MicroUsd
- aos-router — DEV-ONLY edge (T-0025, verified: Cargo.toml `[dev-dependencies]`; `cargo tree -p aos-llm -e normal` has no aos-router). Used only by `tests/ladder.rs` to read `LADDER`. Production code must never import it; aos-router does not depend on aos-llm, so no cycle.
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
- `Error::Decode { context, category, line, column }` (T-0018, verified) holds no serde error and no
  value; build it only with `Error::decode(context, &serde_json::Error)`. Test:
  `error::tests::decode_display_has_no_value`. `error::DecodeCategory` (`#[non_exhaustive]`, lowercase
  Display) mirrors `serde_json::error::Category`; its `From` has no wildcard arm, so a new serde_json
  category breaks compilation. Test: `error::tests::decode_category_maps`.
- serde_json reports a lone `{` as `Eof`, not `Syntax` (inferred from serde_json's error code; the
  test uses `{x}` for Syntax). Write Syntax fixtures with a bad token, not a truncated input.

## Wire types and tools (T-0002, T-0006, T-0017)
- Moved to [aos-llm-wire](aos-llm-wire.md): content blocks, usage, cache control, tool definitions, `tool_choice` (auto/none only), `parse_tool_input` and `tool_result`.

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
- No auto-reconnect anywhere in the parser (ADR-0008); a dropped stream is the caller's error (unchecked: no test pins this; the passthrough tests above do not).

## Model, request config, schema (T-0004, verified by unit tests)
- `model.rs::Model` is `#[non_exhaustive]`, serialized as the id string; ids outside the five known
  ones become `Other(String)` unchanged. `from(Tier)` maps the ladder (Haiku/Sonnet/Opus/Fable).
  `default_effort()`: Opus and Haiku medium, Sonnet, Fable and Mythos high, Other none. Tests: `model::tests::*`.
- `config.rs::GenerationConfig` has private fields and is built by `new(&Model, Effort, ThinkingMode)`, which
  applies the per-model rules (gotcha `api-thinking-config-per-model`). Deserialization (`#[serde(try_from)]`)
  has no model, so it checks only the rule common to all models (BetweenTools and Disabled need effort <= High);
  per-model rules are not rechecked on read. Test: `config::tests::deserialize_rejects_invalid_combo`.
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
  the status, with the body as message: the first 512 bytes of the body, then lossy UTF-8 (verified: `api_error.rs::fallback_message`). Status None without a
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
- SSE `error` events go through `api_error(None, ..)` in [aos-llm-stream](aos-llm-stream.md) (T-0010).

## Advisor tool (T-0007, verified by unit tests)
- `advisor.rs::validate_pair` checks the pair against `PAIRINGS` before any request; an executor absent from the table is rejected. Rules: gotcha `api-advisor-pairing`. Test: `advisor::tests::unknown_executor_rejected`. Every LADDER rung with an advisor is checked by `tests/ladder.rs::every_ladder_advisor_pair_is_valid` (T-0025). `advisor::tests::ladder_advisor_rung_is_valid` spells out the one rung with an advisor (ADR-0004: Sonnet 5.5 executor, Opus 5.5 advisor) because aos-llm cannot import `aos-router::LADDER` (dev-only edge, production code must not). It is redundant with the `tests/ladder.rs` check; removal is open and owned by the advisor.rs card.
- `advisor.rs::AdvisorTool` serializes as `{"type":"advisor_20260301","name":"advisor","model":...}`; `max_uses`, `max_tokens`, `caching` are omitted when None. Wire key `caching` is verified against the Anthropic API reference bundled with Claude Code (`shared/tool-use-concepts.md`): `"caching": {"type": "ephemeral", "ttl": "5m"}`. Test: `advisor::tests::advisor_tool_serializes_wire_shape`.
- Deserialization checks only `type` and `name`, not the pair; re-run `validate_pair` before sending a deserialized tool.
- `advice_is_encrypted` covers opus-5-5/5, sonnet-5-5, haiku-5-5, fable-5*, mythos-5*. Advice is opaque: `advisor_redacted_result` round-trips as `ContentBlock::Unknown`; test: `advisor::tests::advisor_redacted_result_round_trips_opaque`.

## Cost accounting (T-0008, verified by unit tests)
- `cost.rs::cost(model, usage, mode)` returns `MicroUsd`; `spend(...)` returns `aos_core::Spend` with the four token counters (`cache_write_tokens` = `cache_creation_input_tokens`). Rates are uUSD per 1M tokens in `cost.rs::PRICE_TABLE`, `PRICE_TABLE_VERSION = "2026-11-29"`; figures match docs/ARCHITECTURE.md L70-78 (reviewer-confirmed). claude-mythos-5-2 = fable-5-2 rates (inferred from the Anthropic models reference, no Mythos row in ARCHITECTURE.md yet).
- Integer only (I10): tokens x rate summed in u128 in quarter-units (4 x 1_000_000 per uUSD, keeps the 5/4 five-minute write rate integral), batch = exactly half, one ceil-division over all token kinds together. Haiku low card: 1 input (0.1 uUSD) + 1 cache-read (0.01 uUSD) = 1 uUSD, per-kind rounding would give 2. Tests: `cost::tests::ceil_rounding_applied_once`, `batch_halves_cost`.
- Cache writes: 5m = input x 5/4, 1h = input x 2. `1h = min(ephemeral_1h, cache_creation_input_tokens)`; the rest bills at 5m, all of it when the breakdown is absent. `ephemeral_5m` is never read. Tests: `cache_write_5m_and_1h_multipliers`, `cache_creation_without_breakdown_is_5m`.
- Haiku: `Usage::prompt_tokens()` <= 100_000 selects the low card, above it the high card; the card applies to all token kinds (I12, price side). Tests: `haiku_switches_card_above_100k_prompt`, `haiku_exactly_100k_uses_low_card`.
- Unknown model id gives `Error::UnknownPrice(id)`. Results saturate at `u64::MAX` instead of wrapping (budget safety). Test: `unknown_model_is_unknown_price`.
- Reservation bound (T-0031, verified): `cost.rs::input_ceiling(counted)` = counted + counted/10 + 1024; `cost.rs::worst_case(req, ceiling, mode)` prices all input as 1h cache writes plus `max_tokens` output through `cost()`. Never below the real bill while billed input ≤ ceiling. Tests: `cost::tests::worst_case_bounds_every_usage_split`, `input_ceiling_margin_and_saturation`. Neither is re-exported from lib.rs; the guard in [aos-llm-messages](aos-llm-messages.md) uses them inside the crate (T-0032).
- Advisor in the bound: with `U = max_uses`, `A = max_tokens`, executor input is (U+1) × (ceiling + max_tokens + U×A) and each advisor call costs its rates on that context. Raw tools, missing limits and more than one advisor tool are `InvalidRequest` (T-0035; test `cost::tests::worst_case_refuses_two_advisors`; gotcha `worst-case-multi-advisor-underbound` is resolved).

## Status
Done: T-0001, T-0002, T-0003, T-0005, T-0006, T-0007 (advisor), T-0008 (cost), T-0009 (request validation: [aos-llm-request](aos-llm-request.md)), T-0010 (stream: [aos-llm-stream](aos-llm-stream.md)), T-0014 (provider: [aos-llm-provider](aos-llm-provider.md)), T-0015 (fixture recorder, [gated-live-recording](../patterns/gated-live-recording.md)), T-0017, T-0018 (see sections above). T-0019 (2026-11-30): validate-bypass closed, `MessagesClient.http` and `AnthropicProvider.messages` private, raw methods added; see [aos-llm-messages](aos-llm-messages.md). Invariants I1-I3 live in kb/architecture/invariants.md.
Transport (T-0011) is in [aos-llm-transport](aos-llm-transport.md). Message Batches (T-0013, `http` made private and batch id and duplicate tests added by T-0022, spend guard by T-0033) is in [aos-llm-batch](aos-llm-batch.md). Messages client (T-0012) is in [aos-llm-messages](aos-llm-messages.md).

## Decisions (cheap to reverse)
- 2026-11-29: crate-local `Error` is `#[non_exhaustive]`; T-0014 removed its `Unimplemented` variant (2026-11-30).
- 2026-12-08 (M4 part C): advisor-through-the-seam tests and advisor pricing (2026-12-09) is in [aos-llm-cost](aos-llm-cost.md) and [aos-llm-provider](aos-llm-provider.md).
