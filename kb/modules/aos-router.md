---
id: aos-router
type: module
title: aos-router
summary: Chooses the ladder rung for each node attempt and the next rung after a failed verification; policy and statistics, no model. Seam: Router.
tags: [module, router]
related: [adr-0004-routing-ladder]
sources: [crates/aos-router/src/lib.rs, crates/aos-router/Cargo.toml]
status: active
confidence: verified
last_verified: 2026-11-29@0000000
---
# aos-router

Seam: `Router` (route, escalate); data: `LADDER` — `crates/aos-router/src/lib.rs`.

## Depends on
- aos-core — Rung, ModelChoice, Complexity, Risk

## Invariants
- LADDER starts at NoLlm, ends at fable/high, tiers never go down (check: src/lib.rs::tests::ladder_starts_without_llm_and_ends_at_fable)
- Escalation is strictly upward; None means re-plan (check: M4 tests)

## Status
M0: LADDER constant + trait. M4: complexity table, adjustments, Beta-posterior cost rule, 5% exploration.

## Decisions (cheap to reverse)
- 2026-11-29: crate-local `Error` is `#[non_exhaustive]` with an M0 `Unimplemented` variant; replace it as real errors appear.
