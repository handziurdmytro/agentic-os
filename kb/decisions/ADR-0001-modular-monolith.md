---
id: adr-0001-modular-monolith
type: adr
title: Modular monolith with trait seams
summary: One Cargo workspace and one process until M7; every seam that may become a network boundary is a dyn-compatible trait, so distribution swaps implementations, not callers.
tags: [decision, architecture, crates]
related: [adr-0002-event-log-source-of-truth, adr-0007-boxfuture-trait-seams, invariants]
sources: [Cargo.toml, docs/ARCHITECTURE.md]
status: active
confidence: verified
last_verified: 2026-11-29@0000000
decision: accepted
---
# ADR-0001: Modular monolith with trait seams

Date: 2026-11-29 · Decision: accepted · Deciders: owner, founding engineer

## Context
AOS will run planner, kernel and workers on different machines (M7), but until then one owner and
agents iterate daily. Early network boundaries cost latency, operations and debugging time; no
boundaries at all would make M7 a rewrite.

## Decision
- One Cargo workspace (`crates/aos-*`), one process in M0–M6.
- Each future network boundary is a trait: `ModelProvider` (aos-llm), `EventLog` (aos-store),
  `Bus` (aos-bus), `Sandbox` (aos-sandbox), `Tool` (aos-tools), `KnowledgeBase` (aos-kb),
  `ContextAssembler`, `Router`, `Harness`, `Verifier`, `Planner`, `Kernel`.
- Crates depend toward aos-core; no cycles (invariant I6).
- Types crossing seams are `Serialize + Deserialize` so they can cross a wire later (I5).

## Consequences
- In-process implementations first (SQLite, in-process bus); Postgres and JetStream later behind the same traits.
- Tests above a seam use fakes of the trait; only aos-llm needs HTTP mocks.
- Splitting a crate costs a manifest, not an architecture change.

## Alternatives considered
- Services from day one — operations cost before any measurement justifies it.
- A single crate — no enforced dependency direction; compile times grow.

## Revisit when
A seam's in-process implementation is measured to be the bottleneck, or M7 starts.
