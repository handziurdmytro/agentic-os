---
id: aos-llm-request
type: module
title: aos-llm request type and pre-send validation
summary: MessagesRequest builder and validate(): client-side checks turning predictable 400s (prefill, >4 breakpoints, TTL order, bad advisor pair, forced tool_choice) into typed errors; sorted betas.
tags: [module, llm, request, validation]
related: [aos-llm, aos-llm-wire, api-sampling-and-prefill-removed, api-forced-tool-choice-rejected, api-cache-invalidators, api-advisor-pairing, forward-compatible-serde]
sources: [crates/aos-llm/src/types/request.rs::MessagesRequest, crates/aos-llm/src/types/request.rs::MessagesRequest::validate, crates/aos-llm/src/types/request.rs::MessagesRequest::required_betas, crates/aos-llm/src/types/request.rs::MessagesRequestBuilder, crates/aos-llm/src/types/request.rs::SystemBlock, crates/aos-llm/src/types/request.rs::MAX_BREAKPOINTS, crates/aos-llm/src/types/request.rs::tests::four_breakpoints_accepted, crates/aos-llm/src/types/request.rs::tests::five_breakpoints_rejected, crates/aos-llm/src/types/request.rs::tests::ttl_1h_after_5m_rejected, crates/aos-llm/src/types/request.rs::tests::assistant_text_prefill_rejected, crates/aos-llm/src/types/request.rs::tests::serialized_request_has_no_sampling_fields, crates/aos-llm/src/types/request.rs::tests::required_betas_include_advisor, crates/aos-llm/src/types/request.rs::tests::unknown_tool_choice_rejected, crates/aos-llm/src/types/request.rs::tests::request_round_trips_serde, tasks/T-0009.json, tasks/reports/T-0009.md]
status: active
confidence: verified
last_verified: 2026-12-04@4ab355f
---
# aos-llm request type and pre-send validation

Parent: [aos-llm](aos-llm.md). Wire blocks and tool definitions: [aos-llm-wire](aos-llm-wire.md).
Entry point for every caller: `types/request.rs::MessagesRequest::builder(model, max_tokens)`; `build()` calls `validate()`.

## Invariants (all checked by `MessagesRequest::validate`, verified by unit tests)
- `messages` is non-empty: `validate()` rejects an empty list (the last assert of
  `tests::assistant_text_prefill_rejected` builds with no messages and expects an error). The last
  message is not an assistant turn whose last block is Text (prefill). A trailing assistant turn with
  tool_use or server-tool blocks is allowed, because resending it after `pause_turn` is legitimate.
  Test: `tests::assistant_text_prefill_rejected`.
- `tool_choice`, when set, must be sendable (`ToolChoice::is_sendable`). Test: `tests::unknown_tool_choice_rejected`.
- Advisor tools pass `advisor::validate_pair(&model, &tool.model)`, and an advisor `caching` value must be
  sendable. Only sendability is checked on `caching`; it is not counted as a breakpoint. Test: `tests::advisor_pair_validated_on_build`.
- Tool names are unique. Advisor is named `advisor`; Raw tools use their `name` field when present.
- Cache breakpoints: at most `MAX_BREAKPOINTS` (4) across tools, system blocks, message content blocks
  (including blocks nested in tool_result content) and the top-level `cache_control`. Raw tools and
  Unknown blocks are counted through their raw `cache_control`; a missing ttl counts as 5m.
  Tests: `tests::four_breakpoints_accepted`, `tests::five_breakpoints_rejected`, `tests::nested_tool_result_breakpoint_counted`.
- Every breakpoint must be sendable (`CacheControl::is_sendable`, T-0017). An unknown ttl or kind string
  is kept verbatim on deserialize (T-0027) and rejected here with `InvalidRequest`. Test:
  `tests::unknown_ttl_breakpoint_rejected`.
- TTL order in render order (tools, system, messages, top-level): no 1h breakpoint after a 5m one.
  Test: `tests::ttl_1h_after_5m_rejected`.

## Serialization contract
- Field order is fixed: tools, system, messages, then the rest. Render order matters for caching
  (gotcha `api-cache-invalidators`). `tools` and `system` are omitted when empty; `messages` has no
  skip and always serializes (an empty one never reaches the wire, see the first invariant). `None`
  fields are omitted. Source: `types/request.rs::MessagesRequest`.
- `system` accepts a plain string on deserialize. Inside `MessagesRequest`, `ser_system` writes every
  `SystemBlock` with `"type": "text"` (test: `tests::serialized_request_has_no_sampling_fields`).
  A `SystemBlock` serialized on its own has no `type` field (unchecked).
- There are no temperature, top_p, top_k or budget_tokens fields (gotcha `api-sampling-and-prefill-removed`).
  Test: `tests::serialized_request_has_no_sampling_fields`. Round trip: `tests::request_round_trips_serde`.
- `required_betas()` returns a sorted, deduplicated list. It contains `ADVISOR_BETA` when an Advisor tool
  is present or any message holds an advisor_tool_result block. Only this beta is known so far.
  Test: `tests::required_betas_include_advisor`.

## Known limits (inferred from the design, not yet exercised)
- `validate()` does not check `max_tokens` or the `model`/`thinking` pairing; the per-model thinking
  rules live in `GenerationConfig::new` (gotcha `api-thinking-config-per-model`).
- No builder convenience for a plain-string system prompt yet; callers use `SystemBlock::text`.
