---
id: aos-router
type: module
title: aos-router
summary: Chooses the ladder rung for each node attempt and the next rung after a failed verification; policy only, no model. PolicyRouter implements the complexity table and adjustments. Seam: Router.
tags: [module, router]
related: [adr-0004-routing-ladder, aos-llm, api-advisor-pairing, aos-kernel]
sources: [crates/aos-router/src/lib.rs, crates/aos-router/Cargo.toml, crates/aos-llm/tests/ladder.rs, tasks/T-0025.json]
status: active
confidence: verified
last_verified: 2026-12-07@a49fb38
---
# aos-router

Seam: `Router` (route, escalate); data: `LADDER`; impl: `PolicyRouter`; `model_id(Tier)` maps
haiku/sonnet/opus/fable to `claude-haiku-5-5`, `claude-sonnet-5-5`, `claude-opus-5-5`,
`claude-fable-5-2` — `crates/aos-router/src/lib.rs`.

## Depends on
- aos-core — Rung, ModelChoice, Complexity, Risk

## PolicyRouter (M3 slice, 2026-12-07)
- `PolicyRouter::new(available, advisor_ok)` keeps the usable ladder: LADDER minus `NoLlm`, minus
  tiers whose `model_id` `available` rejects. An advisor rung also needs `available(advisor)` and
  `advisor_ok(executor_id, advisor_id)`; aos-cli passes provider capability `advisor` plus
  `aos_llm::advisor::validate_pair`. No usable rung: `Error::NoUsableRung`.
  (test: src/lib.rs::tests::advisor_rung_needs_advisor_ok, src/lib.rs::tests::advisor_rung_needs_both_models_and_the_pair)
- Start from complexity: 1 haiku/low, 2 haiku/high, 3 sonnet/medium, 4 the advisor rung (sonnet/medium + opus advisor; skipped up to opus/medium when it is not usable), 5 opus/high; a missing model moves the start upward (downward only if
  nothing is above). (test: src/lib.rs::tests::start_rungs_follow_complexity_table, src/lib.rs::tests::missing_models_are_skipped_upward)
- Adjustments count positions on the usable ladder, so one step is one usable rung: +1 for
  `irreversible`, +1 per `failed_attempts`, -1 for `kb_pattern`; clamped to the usable range, so an
  agent node never starts at `NoLlm`. (test: src/lib.rs::tests::adjustments_move_along_usable_ladder)
- `escalate` returns the next usable rung strictly above `current`, `None` at the top. The kernel,
  not the router, caps escalations at 2 per node. (test: src/lib.rs::tests::escalation_skips_advisor_and_ends_at_top, src/lib.rs::tests::escalation_walks_through_the_advisor_rung)
- The kernel sets `irreversible = risk == High` and `kb_pattern = false` (crates/aos-kernel/src/lib.rs::Run::run_node).

## Invariants
- LADDER starts at NoLlm, ends at fable/high, tiers never go down (check: src/lib.rs::tests::ladder_starts_without_llm_and_ends_at_fable)
- Every advisor rung of LADDER must be a valid aos-llm pair and every model rung an accepted effort; checked by the dev-only consumer aos-llm: `crates/aos-llm/tests/ladder.rs` (T-0025, verified). aos-llm is a test-only dependent; no production edge (see [aos-llm](aos-llm.md)).
- LADDER is kept unchanged (including the advisor rung) because that test reads it.

## Decisions
- 2026-12-08 (M4 part C): the advisor rung is usable through the `advisor_ok` predicate; the kernel maps `choice.advisor` to a `ModelRef` and calls `AgentLoop::with_advisor` (test: crates/aos-kernel/tests/solve.rs::advisor_rung_sends_the_advisor_model).

## Status
M3 slice: complexity table and adjustments. M4: statistics buckets, Beta-posterior cost rule,
5% exploration, advisor rung.
