---
id: adr-0003-own-anthropic-client
type: adr
title: Own typed Anthropic client in aos-llm
summary: No official Rust SDK exists and community crates are immature; aos-llm owns a typed Messages client with forward-compatible serde, retries, cost accounting and wiremock fixtures.
tags: [decision, aos-llm, api, anthropic]
related: [aos-llm, invariants, api-forced-tool-choice-rejected, api-thinking-config-per-model]
sources: [crates/aos-llm/src/lib.rs, docs/ARCHITECTURE.md]
status: active
confidence: verified
last_verified: 2026-11-29@0000000
decision: accepted
---
# ADR-0003: Own typed Anthropic client in aos-llm

Date: 2026-11-29 · Decision: accepted · Deciders: owner, founding engineer

## Context
AOS's cost model depends on exact control of cache breakpoints, effort, the advisor tool, the Batch
API and usage accounting. There is no official Anthropic Rust SDK; community crates lag an API that
changes monthly.

## Decision
- aos-llm implements the Messages API (SSE streaming, tool use, `cache_control`,
  `output_config.effort`, advisor, batches, count_tokens) on reqwest + reqwest-eventsource, serde, thiserror.
- Forward compatibility: unknown fields are ignored or kept as raw `serde_json::Value`; unknown enum
  variants map to an `Unknown` variant. A new API field never crashes AOS (invariant I3).
- The API key is read only from `ANTHROPIC_API_KEY` at the edge of aos-llm and is redacted from
  Debug output and logs (I1).
- Retries honour `retry-after`; errors are typed (retryable vs not).
- Cost is computed from a versioned price table inside aos-llm, in integer micro-USD (I10).
- Tests use wiremock with recorded fixtures; live calls only in `examples/` behind a flag (I2).

## Consequences
- We own maintenance; platform changes land as cards plus `kb/gotchas/` entries.
- The single `ModelProvider` seam lets everything above aos-llm test against fakes.

## Alternatives considered
- A community crate — immature; would need forking to control caching and the advisor.
- An official SDK in another language behind a sidecar — a network hop and a second runtime.

## Revisit when
An official Anthropic Rust SDK covers what aos-llm needs.
