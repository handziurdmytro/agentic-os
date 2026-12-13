---
id: aos-llm-provider
type: module
title: aos-llm provider adapter
summary: AnthropicProvider implements aos_model::ModelProvider over MessagesClient: validate, provider check, capability check, stream or create, cost in the adapter, Opaque pass-through for thinking blocks.
tags: [module, llm, provider, seam]
related: [aos-llm, aos-model, adr-0009-provider-neutral-model-seam, aos-llm-messages, aos-llm-transport, api-thinking-blocks-model-bound, api-advisor-pairing, trait-seam]
sources: [crates/aos-llm/src/provider.rs::AnthropicProvider, crates/aos-llm/src/provider.rs::AnthropicProvider::new, crates/aos-llm/src/error.rs::Error, crates/aos-llm/tests/provider.rs::provider_over_cap_is_spend_error, tasks/T-0032.json, tasks/reports/T-0032.md, crates/aos-llm/src/convert.rs::to_wire, crates/aos-llm/src/convert.rs::from_wire, crates/aos-llm/src/convert.rs::map_error, crates/aos-llm/src/convert.rs::block_to_part, crates/aos-llm/src/convert.rs::tests, crates/aos-llm/tests/provider.rs, crates/aos-model/src/provider.rs::ModelProvider, tasks/T-0014.json, tasks/reports/T-0014.md, tasks/T-0019.json, tasks/T-0023.json, tasks/reports/T-0023.md]
status: active
confidence: verified
last_verified: 2026-12-04@4ab355f
---
# aos-llm provider adapter

Responsibility: the Anthropic adapter of the neutral seam (ADR-0009). `provider.rs::AnthropicProvider`
implements `aos_model::ModelProvider`, and `convert.rs` maps `aos_model::ChatRequest` to the wire
`MessagesRequest` and back. Written by T-0014 (sonnet/medium, one attempt, reviewer PASS). The code is
in the working tree at HEAD 7fa828c, not yet committed when this card was written.

## Depends on / used by
- [aos-model](aos-model.md): the trait, neutral chat types, `ModelCapabilities`, `Cost`.
- [aos-llm-messages](aos-llm-messages.md): `create`, `stream_to_message`, `count_tokens`. The provider holds a `MessagesClient` and no HTTP code of its own.
- Used by the harness, planner and verify only through `Arc<dyn ModelProvider>`; they never name this type.

## Invariants
- Constructors take the run's ledger: `AnthropicProvider::new(config, key, Arc<SpendLedger>)` and
  `from_env(config, Arc<SpendLedger>)`. There is no constructor without one (T-0032). Every billed send
  goes through the guard of [aos-llm-messages](aos-llm-messages.md).
- An over-cap send returns `aos_model::Error::Spend(SpendError::BudgetExceeded { .. })` with no request
  sent (`provider_over_cap_is_spend_error`, streaming and non-streaming). `convert::map_error` maps
  `Error::Spend` unchanged, and it is not retryable.
- Advisor requests get `max_uses` 3 and `max_tokens` 2048 in `to_wire` (`convert::ADVISOR_MAX_USES`,
  `ADVISOR_MAX_TOKENS`), because `worst_case` refuses an advisor without limits.
- `provider()` is `anthropic`. `capabilities` serves only the static table for claude-fable-5-2, claude-mythos-5-2, claude-opus-5-5, claude-sonnet-5-5 and claude-haiku-5-5; any other id gives `None`, and `send` gives `Unsupported { feature: "model" }`. Test: none for the table or for the `Unsupported` path (unchecked).
- The `messages` field is private, so `send` is the only route from outside the crate that reaches a
  Messages call through this type (T-0019; `compile_fail` doctest in `provider.rs`).
- `send` runs in this order: `ChatRequest::validate`, `to_wire` (provider check), capability check (`caps.check`), then I/O. A wrong provider or a foreign opaque part costs no request. Tests: `wrong_provider_rejected_without_request`, `foreign_opaque_rejected_without_request` (tests/provider.rs). The capability check and the `Unsupported` path have no test in aos-llm (unchecked).
- `count_tokens` runs `prepare` (validate and `to_wire`) and then the count. It does no capability check (`provider.rs::count_tokens`). Test: none (unchecked).
- `to_wire` builds the request through the builder, so `MessagesRequest::validate` runs on every send (see [aos-llm-request](aos-llm-request.md)).
- `to_wire` maps a cache hint to `cache_control` on the last block of the hinted message. An out-of-range index, or a last block that cannot hold `cache_control`, is `InvalidRequest`. Tools map to `{name, description, input_schema, strict: true}`. `output_config.format` equals `OutputFormat::JsonSchema` serialized. An advisor adds an `advisor_20260301` tool and `ADVISOR_BETA`. A foreign advisor or request provider is `WrongProvider`; a Haiku advisor on a Sonnet 5.5 executor is `InvalidRequest`. Tests: `convert::tests::cache_hint_marks_last_block_of_message`, `tools_map_strict_with_description`, `output_schema_maps_to_json_schema_format`, `advisor_maps_to_advisor_tool_and_beta`, `wrong_request_provider_rejected` (T-0023).
- `to_wire` does not call `ChatRequest::validate`. A foreign `Part::Opaque` passes through `part_to_block` unchecked (it only deserializes `raw`). The rejection is done by `send`, which validates first. Verified by reading `convert.rs::part_to_block` and `provider.rs::send`; no direct `to_wire` test covers it.
- Effort is always sent: the request's effort, or `Model::default_effort()`. A model with no default and no request effort is `InvalidRequest`. Test: untested.
- Response blocks other than Text, ToolUse and ToolResult (Thinking, RedactedThinking, Unknown, image) become `Part::Opaque` holding the received JSON, so the next request sends the same bytes back. Test: `thinking_round_trips_as_opaque` (compares the JSON Value in the recorded request body). Reason: [api-thinking-blocks-model-bound](../gotchas/api-thinking-blocks-model-bound.md).
- Cost is computed here: `cost::cost(model, usage, Standard)` gives `Cost::Priced`, and an unknown price gives `Cost::Unknown`. Test: `response_cost_is_priced`.
- `map_error`: `Error::InvalidRequest` stays `InvalidRequest`, and `Error::Spend` stays `Spend`. Every other aos-llm error becomes `Provider { retryable: is_retryable(), message }`. Messages carry no API key (see [aos-llm-transport](aos-llm-transport.md)).
- The key is read only in `ApiKey::from_env`, reached through `AnthropicProvider::from_env`. `ANTHROPIC_API_KEY` appears in no other crate. Verified by the card's grep (T-0014 report).

## Contracts moved from code docs (2026-12-14, convert.rs)
- `to_wire` sets the advisor tool's `max_uses` and `ADVISOR_MAX_TOKENS`; both are required because `cost::worst_case` refuses an advisor without them (test: src/convert.rs::tests::advisor_maps_to_advisor_tool_and_beta, src/cost.rs::tests::worst_case_advisor_requires_limits). A request for another provider is `WrongProvider` (test: src/convert.rs::tests::wrong_request_provider_rejected); the result passed `MessagesRequest::validate` (unchecked); Opaque parts are sent as the raw block they carry (test: tests/provider.rs::thinking_round_trips_as_opaque).
- Tools map to `strict: true` only when `ToolSpec.strict`; otherwise no `strict` key (test: src/convert.rs::tests::tools_map_strict_with_description, src/convert.rs::tests::non_strict_tools_omit_strict).
- Thinking blocks become `Part::Opaque` whose `raw` equals the received JSON (test: tests/provider.rs::thinking_round_trips_as_opaque); redacted thinking and unknown blocks do the same (unchecked). `map_error` text never contains the API key because aos-llm errors never carry it (unchecked).

## Decisions (cheap to reverse)
- 2026-11-30: `to_wire` returns `aos_model::Result` because it must emit `WrongProvider`. Client-side validation maps to `InvalidRequest`, not `Provider`, since it is not a provider failure.
- 2026-11-30: image response blocks are opaque too, not only thinking blocks.
- 2026-11-30: a tool result with `is_error` false omits the field on the wire.
- 2026-11-30: `streaming` defaults to true (long outputs avoid HTTP timeouts).

## Open items
- Closed by T-0023 (2026-11-30): direct unit tests in `convert.rs::tests` for the `to_wire` mappings (cache hints, tools, output schema, advisor, request provider).
- Open: no direct unit tests for `from_wire` and `block_to_part` (response mapping, Opaque round trip, `stop_reason`). They are exercised only through wiremock (T-0023 follow-up).
- Open: whether `to_wire` should reject a foreign `Part::Opaque` itself, or call `ChatRequest::validate`, is undecided. Today only `send` guards it (T-0023 follow-up).
- Closed by T-0019 (2026-11-30): `AnthropicProvider.messages` is private. A `compile_fail,E0616` doctest
  on `AnthropicProvider` proves `p.messages` is unreachable (`provider.rs`), so no caller can skip
  validate, the provider check or the capability check. The fixture recorder now uses its own
  `MessagesClient` and the raw methods ([gated-live-recording](../patterns/gated-live-recording.md)).
- If ADR-0009 is rejected, this card reverts to aos-llm's own trait over `MessagesRequest` (T-0014 `why`).

## Status
T-0032 (2026-11-30, review): constructors take the ledger; `Spend` error mapping; advisor limits in `to_wire`.
Provider tests in `tests/provider.rs` (9 pass) mount the count_tokens fixture for billed sends.
T-0014 (2026-11-30, working tree): adapter and eight provider tests in `tests/provider.rs`, which pass with `scripts/check.sh` (report). The OpenAI-compatible adapter is not written.

## Advisor through the seam (M4 part C, 2026-12-08)
- `ChatRequest.advisor` sends the `advisor_20260301` tool and beta header; `claude-sonnet-5-5` and `claude-opus-5-5` report `advisor` capability; an unpaired advisor is rejected before any I/O (test: crates/aos-llm/tests/provider.rs::advisor_request_carries_tool_and_beta, crates/aos-llm/tests/provider.rs::sonnet_55_reports_advisor_support, crates/aos-llm/tests/provider.rs::unpaired_advisor_is_rejected_without_request).
- Advisor blocks in a response stay opaque parts (test: crates/aos-llm/tests/provider.rs::advisor_response_blocks_are_kept_opaque).
- Advisor tokens are priced: `ChatResponse.cost` is the executor plus every advisor iteration ([aos-llm-cost](aos-llm-cost.md)) (test: crates/aos-llm/tests/provider.rs::advisor_response_cost_includes_advisor_tokens).
- `worst_case_cost` builds the request `send` would build (advisor tool with `ADVISOR_MAX_USES` 3 and `ADVISOR_MAX_TOKENS` 2048) and returns `cost::worst_case` at the given input ceiling; an unknown model or an invalid advisor pair gives `None` (test: crates/aos-llm/tests/provider.rs::worst_case_cost_is_priced_from_the_cost_table).
- Removed 2026-12-09: the `compile_fail` doctest on `messages` privacy went with the no-comments rule; the field stays private (unchecked).
- Decisions: 2026-12-09 (M4 part D): price lookup for the kernel is `ModelProvider::worst_case_cost` here, not a table in aos-kernel.
