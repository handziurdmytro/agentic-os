---
id: trait-seam
type: pattern
title: How to add or implement a trait seam
summary: Seams are Send + Sync traits returning aos_core::BoxFuture with a crate Error; callers hold Arc<dyn Trait>; tests above the seam use an in-memory fake.
tags: [pattern, rust, async, traits, testing]
related: [adr-0001-modular-monolith, adr-0007-boxfuture-trait-seams, aos-core, adr-0016-comments-for-agents]
sources: [crates/aos-core/src/future.rs, crates/aos-store/src/lib.rs::EventLog, crates/aos-model/src/provider.rs::ModelProvider, kb/decisions/ADR-0009-provider-neutral-model-seam.md, .claude/rules/rust.md]
status: active
confidence: verified
last_verified: 2026-12-01@591c61f
---
# How to add or implement a trait seam

## When
A component may move behind a network boundary later (ADR-0001), or tests above it need a fake.

## How
- Trait is `Send + Sync`; async methods return `aos_core::BoxFuture<'a, Result<T>>` with the crate's
  own `Result` (ADR-0007). Canonical: `crates/aos-store/src/lib.rs::EventLog`.
- The model seam is `aos_model::ModelProvider` (crates/aos-model/src/provider.rs, ADR-0009). Adapters
  implement it in their own crate; consumers depend on aos-model only. Its contract doc comments are the
  reference for new seams: validate and check capabilities before I/O, no estimated counts.
- Borrowed arguments share the future's lifetime: `fn read<'a>(&'a self, s: &'a SessionId, ...) -> BoxFuture<'a, ...>`.
- Implement with `Box::pin(async move { ... })`.
- Argument and return types are `Serialize + Deserialize` (I5). Add a `///` to them only when it states
  an invariant, contract, unit or hazard (ADR-0016); no `//` or `//!` notes.
- The doc comment of each method states its contract (atomicity, idempotency, ordering).
- Provide an in-memory fake (in the crate behind a `fake` feature or in the consumer's tests) and
  test consumers against it; only the real implementation's own tests touch I/O.
- Test the fake against the same admission rules as the real adapter (rejected calls are not
  recorded and do not consume scripted results). Reference: crates/aos-model/src/fake.rs::tests.
  A feature-gated fake needs its own check step ([feature-gated-tests-skipped-by-workspace](../gotchas/feature-gated-tests-skipped-by-workspace.md)).
- Callers hold `Arc<dyn Trait>`; the kernel is the composition root that picks implementations.

## Why
Swapping SQLite→Postgres or in-process→JetStream must not change callers; dyn-compatibility keeps
the kernel free of generic parameters.

## Check
`cargo check --workspace`; a `fn _assert_dyn(_: &dyn Trait) {}` compiles for every seam.
