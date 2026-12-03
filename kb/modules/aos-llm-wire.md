---
id: aos-llm-wire
type: module
title: aos-llm wire types and tools
summary: aos-llm Messages wire types (content blocks, usage, cache control) and tool definitions, tool_choice auto/none and tool-use helpers; forward-compat rules per type.
tags: [module, llm, wire, tools]
related: [aos-llm, api-forced-tool-choice-rejected, forward-compatible-serde, serde-error-text-quotes-values, api-known-block-malformed-fails-message, adr-0006-structured-output-over-forced-tools]
sources: [crates/aos-llm/src/types/content.rs::ContentBlock, crates/aos-llm/src/types/response.rs::Usage, crates/aos-llm/src/types/cache.rs::CacheControl, crates/aos-llm/src/tools.rs::ToolDefinition, crates/aos-llm/src/tools.rs::ToolDefinition::new, crates/aos-llm/src/tools.rs::ToolChoice, crates/aos-llm/src/tools.rs::parse_tool_input, crates/aos-llm/src/tools.rs::tool_result, crates/aos-llm/src/types/cache.rs::CacheTtl, crates/aos-llm/src/types/cache.rs::CacheKind, crates/aos-llm/src/types/cache.rs::tests::unknown_ttl_round_trips_verbatim, tasks/T-0002.json, tasks/T-0006.json, tasks/T-0017.json, tasks/T-0018.json, tasks/T-0024.json, tasks/T-0027.json]
status: active
confidence: verified
last_verified: 2026-12-04@4ab355f
---
# aos-llm wire types and tools

Parent module: [aos-llm](aos-llm.md). Forward-compat rules for every type here: pattern
`forward-compatible-serde`.

## Wire types (T-0002, verified by unit tests in `types::`)
- `ContentBlock` deserializes via `serde_json::Value`, dispatching on `type`: text, image, tool_use,
  tool_result are typed; thinking and redacted_thinking are `RawBlock`; every other type is
  `Unknown(RawBlock)`. `crates/aos-llm/src/types/content.rs::ContentBlock`. Raw blocks serialize as
  received. Tests: `content::tests::thinking_blocks_round_trip_unchanged`, `unknown_block_kept_as_raw_value`.
- Typed blocks keep unknown fields in `extra` (flatten); test: `content::tests::unknown_fields_on_typed_block_preserved`.
- `Message.content` accepts a plain string (becomes one Text block) and always serializes as an array;
  test: `content::tests::string_content_becomes_text_block`.
- `Role::Unknown` and `StopReason::Unknown` absorb unknown strings (`#[serde(other)]`); test:
  `response::tests::stop_reason_refusal_and_unknown`.
- T-0027 (verified by tests): `CacheKind` and `CacheTtl` hold an unknown string as `Unknown(String)` and
  serialize it back unchanged, so a received `cache_control` round-trips verbatim. Only `"ephemeral"`,
  `"5m"` and `"1h"` are known. A non-string ttl is still a deserialize error. Both types and
  `CacheControl` are no longer `Copy`. `is_sendable` is false for any `Unknown`. Tests:
  `cache::tests::unknown_ttl_round_trips_verbatim`, `cache::tests::unknown_kind_round_trips_verbatim`,
  `cache::tests::non_string_ttl_is_error`, `content::tests::text_block_unknown_ttl_round_trips`.
  Gotcha: `serde-unit-unknown-variant-rewrites-value`.
- `Usage.prompt_tokens()` = input + cache_creation + cache_read. Null or missing cache counters read as 0.
  Test: `response::tests::usage_cache_creation_breakdown`.
- T-0017 (verified by tests): `CacheTtl::Unknown` + `is_sendable` on `CacheTtl`/`CacheControl`; malformed
  text/image/tool_use/tool_result blocks fall back to raw (gotchas `api-known-block-malformed-fails-message`,
  `serde-error-text-quotes-values`). `is_sendable` guards unknown ttl/kind values before a request is built.
  The open item (an echoed unknown ttl re-serialized as `"Unknown"`) is resolved by T-0027 (see above).
- Fixtures: `crates/aos-llm/tests/fixtures/messages/response_{text,tool_use,thinking,refusal,unknown}.json`,
  loaded with `include_str!`. Hand-written, not captured from the live API.

## Tools (T-0006, verified by unit tests in `tools::`)
- `ToolDefinition` skips None optional fields when serializing and keeps unknown fields in `extra`
  (flatten). `for_type::<T: JsonSchema>` builds the schema with `schema.rs::json_schema_for`, so
  `additionalProperties: false` is present; `strict` is needed for strict tools. Tests:
  `tools::tests::schema_from_schemars_type`, `strict_tool_serializes_strict_true`,
  `eager_input_streaming_omitted_unless_set`, `tool_definition_keeps_unknown_fields`.
- T-0024 (verified by tests): `ToolDefinition::new(name, input_schema)` stores a hand-written schema
  verbatim (no closing, so a schema without `additionalProperties` stays without it), leaves every
  optional field None and `extra` empty. `for_type` is `new` plus `description`, so only it closes
  schemas. Strict tools still need `strict()`. `.description(..)` sets the description. Tests:
  `tools::tests::new_keeps_schema_verbatim`, `tools::tests::new_with_description_and_strict`.
- `ToolChoice` has only `auto` (optional `disable_parallel_tool_use`) and `none` on the wire. Forced
  modes are unrepresentable: `any` and `tool` deserialize to `Unknown`, and `is_sendable()` is false
  for `Unknown` (never sent). ADR-0006 and gotcha `api-forced-tool-choice-rejected` give the reason.
  Test: `tools::tests::forced_tool_choice_unrepresentable` (exhaustive match over the variants, so a new
  variant breaks compilation there); `tools::tests::unknown_tool_choice_not_sendable`.
- `parse_tool_input::<T>(&ContentBlock)` returns `Error::Decode { context: "tool input" }` when a
  tool_use input does not match `T`, and `Error::InvalidRequest` for any non-tool_use block. Test:
  `tools::tests::parse_tool_input_mismatch_is_decode_error`. The Decode error holds only category and
  position (T-0018; built by `error.rs::Error::decode`), so its Display and Debug never show the input.
  Test: `tools::tests::parse_tool_input_error_hides_input_value`. See `serde-error-text-quotes-values`.
- `tool_result(id, content, is_error)` writes `is_error` only when true. Test:
  `tools::tests::tool_result_helper_sets_is_error`.
- Resolved by T-0024: the untyped-schema constructor exists (see the T-0024 bullet above). Callers with
  hand-written JSON (MCP schemas) must use `new`, not a struct literal, so new fields do not break them.
