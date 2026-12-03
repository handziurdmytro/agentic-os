---
id: aos-router
type: module
title: aos-router
summary: Chooses the ladder rung for each node attempt and the next rung after a failed verification; policy and statistics, no model. Seam: Router.
tags: [module, router]
related: [adr-0004-routing-ladder, aos-llm, api-advisor-pairing]
sources: [crates/aos-router/src/lib.rs, crates/aos-router/Cargo.toml, crates/aos-llm/tests/ladder.rs, tasks/T-0025.json]
status: active
confidence: verified
last_verified: 2026-12-04@4ab355f
---
# aos-router

Seam: `Router` (route, escalate); data: `LADDER` — `crates/aos-router/src/lib.rs`.

## Depends on
- aos-core — Rung, ModelChoice, Complexity, Risk

## Invariants
- LADDER starts at NoLlm, ends at fable/high, tiers never go down (check: src/lib.rs::tests::ladder_starts_without_llm_and_ends_at_fable)
- Escalation is strictly upward; None means re-plan (check: M4 tests)
- With under 20 observations in a (kind, complexity, rung) bucket the complexity table decides; from 20 the expected-cost rule decides (docs/ARCHITECTURE.md, adjustments and cost rule; check: M4 tests)
- Every advisor rung of LADDER must be a valid aos-llm pair and every model rung an accepted effort; checked by the dev-only consumer aos-llm: `crates/aos-llm/tests/ladder.rs` (T-0025, verified). aos-llm is a test-only dependent; no production edge (see [aos-llm](aos-llm.md)).

## Status
M0: LADDER constant + trait. M4: complexity table, adjustments, Beta-posterior cost rule, 5% exploration.

## Decisions (cheap to reverse)
- 2026-11-29: crate-local `Error` is `#[non_exhaustive]` with an M0 `Unimplemented` variant; replace it as real errors appear.
