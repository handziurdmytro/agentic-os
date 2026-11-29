---
id: aos-llm
type: module
title: aos-llm
summary: Typed Anthropic Messages client: SSE, tools, cache control, effort, advisor, batch, count_tokens, retries, typed errors, cost accounting. Seam: ModelProvider.
tags: [module, llm]
related: [adr-0003-own-anthropic-client, adr-0006-structured-output-over-forced-tools, api-forced-tool-choice-rejected, api-thinking-config-per-model]
sources: [crates/aos-llm/src/lib.rs, crates/aos-llm/Cargo.toml]
status: active
confidence: verified
last_verified: 2026-11-29@0000000
---
# aos-llm

Seam: `ModelProvider` (send, count_tokens) — `crates/aos-llm/src/lib.rs`.

## Depends on
- aos-core — BoxFuture, Tier/Effort, MicroUsd
- serde_json — raw Value passthrough for unknown fields

## Invariants
- API key only from ANTHROPIC_API_KEY, never logged (I1) (check: M1 card)
- Unknown fields/variants deserialize (I3) (check: M1 cards, fixture tests)
- No real API calls in tests (I2) (check: wiremock fixtures, M1)

## Status
M0: trait + placeholder MessageRequest/MessageResponse (raw JSON). M1 backlog T-0001.. replaces them.

## Decisions (cheap to reverse)
- 2026-11-29: crate-local `Error` is `#[non_exhaustive]` with an M0 `Unimplemented` variant; replace it as real errors appear.
