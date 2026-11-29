---
id: aos-llm-provider
type: module
title: aos-llm provider adapter
summary: AnthropicProvider implements aos_model::ModelProvider over MessagesClient: validate, provider check, capability check, stream or create, cost in the adapter, Opaque pass-through for thinking blocks.
tags: [module, llm, provider, seam]
related: [aos-llm, aos-model, adr-0009-provider-neutral-model-seam, aos-llm-messages, aos-llm-transport, api-thinking-blocks-model-bound, api-advisor-pairing, trait-seam]
sources: [crates/aos-llm/src/provider.rs::AnthropicProvider, crates/aos-llm/src/convert.rs::to_wire, crates/aos-llm/src/convert.rs::from_wire, crates/aos-llm/src/convert.rs::map_error, crates/aos-llm/src/convert.rs::block_to_part, crates/aos-llm/tests/provider.rs, crates/aos-model/src/provider.rs::ModelProvider, tasks/T-0014.json, tasks/reports/T-0014.md]
status: active
confidence: verified
last_verified: 2026-11-30@eaaef9e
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
- `provider()` is `anthropic`. `capabilities` serves only the static table for claude-fable-5-2, claude-mythos-5-2, claude-opus-5-5, claude-sonnet-5-5 and claude-haiku-5-5; any other id gives `None`, and `send` gives `Unsupported { feature: "model" }`. Test: none for the table itself (untested).
- `send` runs in this order: `ChatRequest::validate`, `to_wire` (provider check), capability check, then I/O. So a wrong provider or an unknown model costs no request. Tests: `wrong_provider_rejected_without_request`, `foreign_opaque_rejected_without_request`.
- `to_wire` builds the request through the builder, so `MessagesRequest::validate` runs on every send (see [aos-llm-request](aos-llm-request.md)).
- Effort is always sent: the request's effort, or `Model::default_effort()`. A model with no default and no request effort is `InvalidRequest`. Test: untested.
- Response blocks other than Text, ToolUse and ToolResult (Thinking, RedactedThinking, Unknown, image) become `Part::Opaque` holding the received JSON, so the next request sends the same bytes back. Test: `thinking_round_trips_as_opaque` (compares the JSON Value in the recorded request body). Reason: [api-thinking-blocks-model-bound](../gotchas/api-thinking-blocks-model-bound.md).
- Cost is computed here: `cost::cost(model, usage, Standard)` gives `Cost::Priced`, and an unknown price gives `Cost::Unknown`. Test: `response_cost_is_priced`.
- `map_error`: `Error::InvalidRequest` stays `InvalidRequest`. Every other aos-llm error becomes `Provider { retryable: is_retryable(), message }`. Messages carry no API key (see [aos-llm-transport](aos-llm-transport.md)).
- The key is read only in `ApiKey::from_env`, reached through `AnthropicProvider::from_env`. `ANTHROPIC_API_KEY` appears in no other crate. Verified by the card's grep (T-0014 report).

## Decisions (cheap to reverse)
- 2026-11-30: `to_wire` returns `aos_model::Result` because it must emit `WrongProvider`. Client-side validation maps to `InvalidRequest`, not `Provider`, since it is not a provider failure.
- 2026-11-30: image response blocks are opaque too, not only thinking blocks.
- 2026-11-30: a tool result with `is_error` false omits the field on the wire.
- 2026-11-30: `streaming` defaults to true (long outputs avoid HTTP timeouts).

## Open items
- `to_wire` mappings for cache hints (`after_message` on the last block), tools (`strict`), `output_schema` (`OutputFormat::JsonSchema`) and advisor (`Tool::Advisor`) are exercised only indirectly through `tests/provider.rs` and `tests/messages.rs`. Follow-up: direct unit tests in `convert.rs` (reviewer note, T-0014).
- `AnthropicProvider.messages` is `pub`, and `MessagesClient.http` is `pub` (see [aos-llm-messages](aos-llm-messages.md)). A caller can reach `provider.messages.http.post_json` and skip validate, the provider check and the capability check. Untested. Follow-up: make the field private, or make the transport post methods `pub(crate)`, and add a test that the provider path is the only path.
  T-0015 (2026-11-30): the fixture recorder (`examples/record_fixtures.rs::main`) reads raw bodies through
  this same field, so closing the gap needs a sanctioned raw-bytes path for the recorder
  ([gated-live-recording](../patterns/gated-live-recording.md)).
- If ADR-0009 is rejected, this card reverts to aos-llm's own trait over `MessagesRequest` (T-0014 `why`).

## Status
T-0014 (2026-11-30, working tree): adapter and eight provider tests in `tests/provider.rs`, which pass with `scripts/check.sh` (report). The OpenAI-compatible adapter is not written.
