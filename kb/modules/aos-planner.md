---
id: aos-planner
type: module
title: aos-planner
summary: Turns a request into a TaskGraph via a strong model and validates it deterministically (acyclic, unique ids, deps, scope overlap, budgets). Seam: Planner.
tags: [module, planner]
related: [adr-0006-structured-output-over-forced-tools, aos-kernel]
sources: [crates/aos-planner/src/lib.rs, crates/aos-planner/Cargo.toml]
status: active
confidence: verified
last_verified: 2026-11-29@0000000
---
# aos-planner

Seam: `Planner` (plan, replan); `validate` — `crates/aos-planner/src/lib.rs`.

## Depends on
- aos-core — TaskGraph, Budget
- aos-llm — planner model

## Invariants
- No graph reaches the kernel without validate() (check: M3 tests)
- Re-planning replaces only the failed node's subgraph (check: M3 tests)

## Status
M0: trait + GraphError + validate() todo!(). The dev harness equivalent is scripts/task.sh validate/conflicts.

## Decisions (cheap to reverse)
- 2026-11-29: crate-local `Error` is `#[non_exhaustive]` with an M0 `Unimplemented` variant; replace it as real errors appear.
