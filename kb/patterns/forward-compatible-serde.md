---
id: forward-compatible-serde
type: pattern
title: Forward-compatible serde for wire and log types
summary: Wire and persisted types must survive unknown fields and enum variants - serde(other) Unknown variants, raw Value passthrough, never deny_unknown_fields.
tags: [pattern, serde, api, aos-llm, compatibility]
related: [invariants, adr-0003-own-anthropic-client, adr-0002-event-log-source-of-truth, api-known-block-malformed-fails-message, serde-error-text-quotes-values]
sources: [crates/aos-core/src/event.rs::EventKind, crates/aos-llm/src/types/content.rs::ContentBlock, crates/aos-llm/src/types/cache.rs::CacheKind, crates/aos-llm/src/types/cache.rs::CacheTtl, crates/aos-llm/src/config.rs::ThinkingParam, .claude/rules/rust.md, tasks/T-0002.json, tasks/T-0004.json, tasks/T-0017.json, tasks/T-0027.json]
status: active
confidence: verified
last_verified: 2026-11-30@b59ef93
---
# Forward-compatible serde for wire and log types

## When
Any type deserialized from the Anthropic API, MCP, or the event log (written by a possibly newer AOS).

## How
- Unknown **fields**: default serde behaviour ignores them; never add `#[serde(deny_unknown_fields)]`.
  Where the content matters (e.g. a content block we do not model), keep it as `serde_json::Value`.
- Unknown **variants** of internally tagged enums: a unit variant `#[serde(other)] Unknown`
  (canonical example: `crates/aos-core/src/event.rs::EventKind::Unknown`). The payload is dropped.
- When the payload of an unknown variant must round-trip (content blocks sent back to the API,
  e.g. thinking or advisor blocks), do not use `serde(other)`: deserialize the block to
  `serde_json::Value` first, match on `type`, and keep unknown blocks as `Value` so they are sent
  back byte-for-byte (thinking blocks must be returned unchanged: `api-thinking-blocks-model-bound`).
- Hybrid case (T-0002, `aos-llm` content blocks): typed structs for block types we use, raw `Value`
  for the rest. A typed block with malformed fields falls back to `Unknown(RawBlock)` with a value-free
  `warn!` (T-0017; test `content::tests::malformed_text_block_falls_back_to_raw`). Gotchas:
  `api-known-block-malformed-fails-message` (resolved), `serde-error-text-quotes-values`.
- Unknown **string values** that must round-trip (T-0027, verified by tests): a unit `Unknown` variant
  serializes by its variant name and rewrites the received value (gotcha
  `serde-unit-unknown-variant-rewrites-value`). Hold the string instead: `Unknown(String)` with
  hand-written serde that maps known strings to variants and anything else to `Unknown(s)`, writing `s`
  back unchanged (`cache.rs::CacheTtl`, `cache.rs::CacheKind`). Such a type cannot be `Copy`. Guard every
  outgoing value with `is_sendable` (e.g. `cache.rs::CacheControl::is_sendable`) before a request is built.
- Mark public enums `#[non_exhaustive]` so adding variants is not a breaking change.
- Received vs send-only types (T-0004, `aos-llm` config):
  - Received (we deserialize what the API sends): unit variant `#[serde(other)] Unknown`.
  - Send-only (we only serialize our own intent, e.g. `ThinkingParam`, `ThinkingMode`, `OutputFormat`,
    `ThinkingDisplay`): `#[non_exhaustive]` and NO `Unknown` variant. An Unknown variant would let an
    unvalidated value pass `GenerationConfig::new`, which is the validation point.
  - `GenerationConfig` is the exception among send-only types: it is `#[serde(try_from)]`, so a
    deserialized value goes through the same checks as `new`. Test: `config::tests::deserialize_rejects_invalid_combo`.
- Numbers from the API that may grow (token counts) are `u64`.

## Why
The API changes monthly; a new field or block type must never crash AOS (invariant I3). Logs outlive
the binary that wrote them (ADR-0002).

## Check
Each wire type has a fixture test with an extra unknown field and an unknown variant
(e.g. `crates/aos-core/src/event.rs::tests::unknown_event_kind_deserializes`).
