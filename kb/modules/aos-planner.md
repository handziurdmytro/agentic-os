---
id: aos-planner
type: module
title: aos-planner
summary: Turns a request into a TaskGraph via a strong model and validates it deterministically (acyclic, unique ids, unknown deps, write-scope overlap). Seam: Planner.
tags: [module, planner]
related: [adr-0006-structured-output-over-forced-tools, adr-0009-provider-neutral-model-seam, aos-model, aos-kernel]
sources: [crates/aos-planner/src/lib.rs, crates/aos-planner/Cargo.toml]
status: active
confidence: verified
last_verified: 2026-12-04@4ab355f
---
# aos-planner

Seam: `Planner` (plan, replan); `validate` — `crates/aos-planner/src/lib.rs`.

## Depends on
- aos-core — TaskGraph, Budget
- aos-model — `aos_model::ModelProvider` for the planner model (crates/aos-model/src/provider.rs); no adapter edge

## Invariants
- No graph reaches the kernel without validate() (check: M3 tests)
- `validate` returns a `GraphError` (Cycle, DuplicateId, UnknownDep, ScopeOverlap); it has no budget check, because the signature takes no request budget (verified: crates/aos-planner/src/lib.rs)
- Re-planning is triggered by two consecutive verification failures of a node (docs/ARCHITECTURE.md routing flow; inferred from the M0 header, no code yet) and replaces only the failed node's subgraph (check: M3 tests)

## Status
M0: trait + GraphError + validate() todo!(). The dev harness equivalent is scripts/task.sh validate/conflicts.

## Decisions (cheap to reverse)
- 2026-11-29: crate-local `Error` is `#[non_exhaustive]` with an M0 `Unimplemented` variant; replace it as real errors appear.
