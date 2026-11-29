---
id: aos-model
type: module
title: aos-model
summary: Provider-neutral model seam (ADR-0009): ModelProvider trait, neutral chat types, per-model capabilities, rejection of unsupported hints, scripted FakeProvider. No adapter code.
tags: [module, model, seam]
related: [adr-0009-provider-neutral-model-seam, adr-0007-boxfuture-trait-seams, trait-seam, api-thinking-blocks-model-bound, aos-core, aos-llm, aos-harness, aos-planner, aos-verify]
sources: [crates/aos-model/src/lib.rs, crates/aos-model/src/provider.rs::ModelProvider, crates/aos-model/src/chat.rs::ChatRequest, crates/aos-model/src/capabilities.rs::ModelCapabilities, crates/aos-model/src/fake.rs::FakeProvider, crates/aos-model/tests/seam.rs, crates/aos-core/src/model.rs::ProviderId, tasks/T-0016.json, tasks/reports/T-0016.md]
status: active
confidence: verified
last_verified: 2026-11-29@06c6a26
---
# aos-model

Responsibility: the provider-neutral model seam; adapters live in their own crates. Seam: `aos_model::ModelProvider` (crates/aos-model/src/provider.rs::ModelProvider), held as `Arc<dyn ModelProvider>`.

## Depends on / used by
- aos-core: `ProviderId`, `ModelRef` (provider-qualified model identity), `Effort`, `MicroUsd`, `BoxFuture`.
- Used by aos-harness, aos-planner, aos-verify. They depend on this crate and never on an adapter, so their tests run against `FakeProvider`.
- Implemented by the Anthropic adapter `aos_llm::AnthropicProvider` (T-0014, working tree; see [aos-llm](aos-llm.md)). The OpenAI-compatible adapter is not written yet.

## Invariants
- `send` runs `ChatRequest::validate` and `ModelCapabilities::check` before any I/O. A hinted feature the model lacks is `Error::Unsupported`, never dropped. test: crates/aos-model/tests/seam.rs::unsupported_hint_rejected_before_send
- An `Opaque` part is valid only for the `ModelRef` that produced it, also when nested in a tool result. test: crates/aos-model/tests/seam.rs::foreign_opaque_rejected; src/chat.rs::tests::rejects_foreign_opaque_even_nested
- Unknown part types deserialize and round-trip unchanged. test: crates/aos-model/tests/seam.rs::unknown_part_round_trips
- The trait is dyn-compatible. test: crates/aos-model/tests/seam.rs::provider_is_dyn_compatible
- Tool names are unique and cache hint indexes are in range. test: src/chat.rs::tests::rejects_duplicate_tools_and_bad_cache_index
- `count_tokens` is exact or `Unsupported`, never estimated; the fake returns `Unsupported` when `exact_token_count` is false. test: untested (no fake unit test yet)
- `ProviderId` and a non-empty `ModelRef.model` are checked on deserialization too. test: crates/aos-core/src/model.rs tests

## Decisions (cheap to reverse)
- 2026-11-29: `ModelRefError` lives in aos-core `model.rs`, not in aos-model `error.rs`, because T-0016 could not write error.rs.
- 2026-11-29: seam tests drive futures with a no-op waker, so the crate needs no async runtime.
- 2026-11-29: the fake sits here behind feature `fake`, so consumer tests never depend on a vendor.

## Status
T-0016 (2026-11-29): seam trait, chat types, capabilities, `FakeProvider` and five seam tests are real. T-0014 (2026-11-30, working tree) added the first adapter in aos-llm; this crate still has no adapter code. Mapping ladder rungs to `ModelRef` is M2 (ADR-0009).
