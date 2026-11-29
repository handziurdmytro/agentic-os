---
id: adr-0009-provider-neutral-model-seam
type: adr
title: Provider-neutral model seam with capability-checked adapters
summary: ModelProvider moves to a new aos-model crate with neutral chat types and per-model capabilities; aos-llm becomes the Anthropic adapter, an OpenAI-compatible adapter follows.
tags: [decision, aos-model, aos-llm, providers]
related: [adr-0003-own-anthropic-client, adr-0007-boxfuture-trait-seams, adr-0006-structured-output-over-forced-tools, api-thinking-blocks-model-bound, aos-llm, invariants]
sources: [tasks/T-0014.json, tasks/T-0016.json, crates/aos-llm/src/lib.rs, crates/aos-core/src/model.rs]
status: active
confidence: inferred
last_verified: 2026-11-29@0000000
decision: accepted
---
# ADR-0009: Provider-neutral model seam with capability-checked adapters

Date: 2026-11-29 · Decision: accepted by the owner on 2026-11-29 · Deciders: owner, founding engineer

## Context
The owner wants to run AOS on other providers too (free tiers of Gemini and Groq first). Today the
only model seam, `aos_llm::ModelProvider`, takes Anthropic wire types, so every consumer (harness,
planner, verify) would depend on Anthropic. Its signature is not settled yet (T-0014 has not run),
which makes now the cheapest moment to change it. Gemini and Groq both expose OpenAI-compatible
chat endpoints, so one adapter covers both.

## Decision
- New crate `aos-model` owns the seam: `ModelProvider` (`capabilities`, `send`, `count_tokens`,
  BoxFuture per ADR-0007) plus neutral types `ChatRequest`, `ChatMessage`, `Part`, `ToolSpec`,
  `ChatResponse`, `StopReason`, `Usage`, `Cost`, `ModelCapabilities`, and a scripted `FakeProvider`
  behind feature `fake`. Consumers depend on aos-model, never on an adapter; only the composition
  root (aos-kernel, binaries) names adapters.
- `aos_core::ModelRef { provider: ProviderId, model }` identifies a model everywhere (events,
  routing). `Tier`/`ModelChoice` stay until the M2 router card maps ladder rungs to `ModelRef`s
  from config.
- Provider-specific features are typed hints in `ChatRequest` (effort, output schema, cache
  breakpoints, advisor). An adapter whose model lacks a hinted feature returns
  `Error::Unsupported { feature }`; it never drops a hint silently, because that changes behaviour
  and cost. The router only picks models whose `ModelCapabilities` cover the node.
- Content the neutral model cannot express (thinking blocks, signatures, server-tool blocks) is
  `Part::Opaque { model: ModelRef, raw }`, sent back verbatim and only to the same `ModelRef`; an
  adapter given a foreign opaque part returns an error (api-thinking-blocks-model-bound).
- `count_tokens` is exact or `Error::Unsupported`. Counting by characters stays forbidden: a model
  without a count endpoint is routable only once it has an exact counter (its own tokenizer).
- Every response carries `Cost`: `Priced(MicroUsd)`, `Free` (a free tier, tokens still recorded)
  or `Unknown`. Evals report free-tier arms by success rate and tokens, not by dollars.
- Each adapter reads only its own key variable at its edge (`ANTHROPIC_API_KEY` in aos-llm;
  e.g. `GROQ_API_KEY`, `GEMINI_API_KEY` in the OpenAI-compatible adapter). On acceptance, invariant
  I1 and the CLAUDE.md secrets rule are restated per provider.
- A provider is disabled until the owner enables it in config; enabling it is the owner's
  acknowledgement of that provider's data terms (some free tiers may use inputs for training).
- aos-llm keeps its full Anthropic surface (ADR-0003 stands); it adds an `AnthropicProvider`
  adapter. The OpenAI-compatible adapter is a separate crate planned after M1.

## Consequences
- Harness, planner and verify are testable against `FakeProvider` with no Anthropic types.
- One mapping layer per adapter to own and test (wiremock only, invariant I2).
- Anthropic-only optimisations (advisor, cache TTLs, effort) stay available but are gated by
  capabilities, so other providers sit on lower rungs until evals justify more.

## Alternatives considered
- Keep the seam Anthropic-shaped and translate other providers into Anthropic types: leaks one
  vendor's quirks into every adapter and makes capability gaps invisible.
- A lowest-common-denominator API without hints: loses caching, effort and the advisor, which
  are the core of AOS's cost model.
- An external gateway (LiteLLM-style proxy): a network hop and a second runtime, no typed errors.

## Revisit when
A third adapter needs a hint that does not fit `ChatRequest`, or evals show the mapping costs a
measurable success-rate drop on Anthropic models.
