---
id: aos-kernel
type: module
title: aos-kernel
summary: Runs a request's task graph: DAG scheduling, concurrency, budgets, routing/escalation, retries, re-planning; wires every other library crate. Seam: Kernel.
tags: [module, kernel]
related: [adr-0002-event-log-source-of-truth, adr-0004-routing-ladder]
sources: [crates/aos-kernel/src/lib.rs, crates/aos-kernel/Cargo.toml]
status: active
confidence: verified
last_verified: 2026-11-29@0000000
---
# aos-kernel

Seam: `Kernel` (submit, wake, cancel) — `crates/aos-kernel/src/lib.rs`.

## Depends on
- aos-store, aos-bus, aos-router, aos-context, aos-harness, aos-verify, aos-planner — it is the composition root of the pipeline

## Invariants
- Every state change is appended to the log before it takes effect (I7) (check: M3 tests)
- A node never runs twice at once; escalation starts a fresh session (check: M3 tests)
- Spend never exceeds the request budget (check: M4 tests)

## Status
M0: trait + KernelConfig. M3: scheduling. M4: budgets.

## Decisions (cheap to reverse)
- 2026-11-29: crate-local `Error` is `#[non_exhaustive]` with an M0 `Unimplemented` variant; replace it as real errors appear.
