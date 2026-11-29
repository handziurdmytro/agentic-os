---
id: adr-0007-boxfuture-trait-seams
type: adr
title: Dyn-compatible async seams via BoxFuture
summary: Async trait seams return aos_core::BoxFuture (Pin<Box<dyn Future + Send>>) so they work as Arc<dyn Trait> without async-trait or a runtime in aos-core.
tags: [decision, rust, async, traits]
related: [adr-0001-modular-monolith, aos-core]
sources: [crates/aos-core/src/future.rs, crates/aos-store/src/lib.rs]
status: draft
confidence: verified
last_verified: 2026-11-29@0000000
decision: proposed
---
# ADR-0007: Dyn-compatible async seams via BoxFuture

Date: 2026-11-29 · Decision: proposed (needs the owner) · Deciders: owner

## Context
Seams (EventLog, Bus, ModelProvider, ...) are used as `Arc<dyn Trait>` so implementations can be
swapped at runtime (SQLite vs Postgres, fake vs real). Native `async fn` in traits is not
dyn-compatible. Options: the async-trait macro, trait-variant, or a hand-written boxed future.

## Decision (proposed; applied in M0 as the most conservative option)
Trait methods return `aos_core::BoxFuture<'a, Result<T>>` =
`Pin<Box<dyn Future<Output = T> + Send + 'a>>`. No macro dependency; aos-core stays runtime-free;
one allocation per call, negligible next to network or disk I/O.

## Consequences
- Implementations write `Box::pin(async move { ... })`.
- A hot in-process path measured to suffer can gain a generic, non-dyn variant later.

## Alternatives considered
- async-trait — the same boxing plus a proc-macro and worse error messages.
- Native async fn in traits with generics everywhere — not dyn-compatible; generic explosion in the kernel.

## Revisit when
Rust stabilises dyn-compatible async fn in traits, or profiling shows the boxing matters.
