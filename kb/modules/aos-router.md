---
id: aos-router
type: module
title: aos-router
summary: Chooses the ladder rung for each node attempt and the next rung after a failed verification; policy only, no model. PolicyRouter implements the complexity table and adjustments. Seam: Router.
tags: [module, router]
related: [adr-0031-self-hosting-card-runner, adr-0004-routing-ladder, adr-0020-pooled-routing-buckets, aos-llm, api-advisor-pairing, aos-kernel]
sources: [crates/aos-router/src/lib.rs, crates/aos-router/Cargo.toml, crates/aos-llm/tests/ladder.rs, tasks/T-0025.json]
status: active
confidence: verified
last_verified: 2026-12-14@4d3c18f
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

## StatsRouter (M4 part B, ADR-0004, ADR-0020)
- `StatsRouter::new(PolicyRouter, Vec<BucketStats>, StatsConfig)`; `StatsConfig::new(draw)` sets `min_obs` 20, `explore` 0.05, `verify_cost` $0.002 (a guess), `default_cost` = `default_rung_cost` (haiku $0.01, sonnet $0.05, opus $0.10, fable $0.30, an advisor adds its tier; the kernel's `default_expected_cost` delegates to it). `draw: Arc<dyn Fn() -> f64>` is the injected random source in [0, 1); `seeded_draw(seed)` is an xorshift64 behind a Mutex (test: src/lib.rs::tests::seeded_draw_is_deterministic_and_in_unit_range).
- `route_with_reason` returns `(Rung, RouteReason { source: policy|stats|pooled|explore, plus `budget` set only by the kernel when it skips unaffordable rungs, expected_cost, n })`; `Router::route_with_reason` defaults to `route` plus a policy reason with cost 0, so other routers keep working. `route` of the StatsRouter is the same pick. `escalate` is the policy's (test: src/lib.rs::tests::stats_router_escalates_like_the_policy).
- Per usable rung k, bottom to top: `p_k = (passed + 1) / (n + 2)`, `c_k = cost_sum / n` (n >= 1, else `default_cost`), `E_top = c_top / max(p_top, 0.05)`, `E_k = c_k + (1 - p_k) (verify_cost + E_{k+1})`, `k+1` being the next usable rung. Pick `argmin E_k` over rungs with `n >= min_obs`; a relative 1e-9 tolerance makes ties go to the cheaper rung (test: src/lib.rs::tests::equal_expected_cost_picks_the_cheaper_rung). `reason.expected_cost` is `c_k` of the chosen rung (not `E_k`), `reason.n` its observations in the bucket used.
- Below `min_obs` on every usable rung of the (kind, complexity) bucket, the same computation runs on the pool of all kinds at that complexity (source `pooled`), then the policy (test: src/lib.rs::tests::below_min_observations_routes_by_policy, src/lib.rs::tests::pooled_bucket_covers_a_thin_kind).
- Cheap, reliable rungs win; unreliable cheap ones lose to dear, reliable ones (test: src/lib.rs::tests::cheap_rung_with_high_pass_rate_beats_the_policy_start, src/lib.rs::tests::unreliable_cheap_rung_loses_to_an_expensive_reliable_one).
- Exploration: with probability `explore` the usable rung one below the pick is routed (source `explore`); the draw is taken only when a statistical pick exists and a lower rung at or above the floor exists (test: src/lib.rs::tests::exploration_routes_one_rung_lower_at_the_draw).
- Floor: for `irreversible`, `risk == High` or `failed_attempts > 0` no rung below the policy's rung for that input (kb_pattern ignored, high risk counted as irreversible) is chosen or explored; with no eligible statistical rung the policy rung is used (test: src/lib.rs::tests::irreversible_floor_is_never_undercut).
- Hazard: unobserved rungs enter the chain with p = 0.5 and the default cost, so escalation looks expensive until the upper rungs have data (unchecked).

## FloorRouter (M8 part B, 2026-12-14, ADR-0031)
- `floor_rung(usable, hint)`: the first usable rung of the hint's tier with (effort, advisor) at or above the hint's, else that tier's last rung with the same advisor presence (else its last), else the first rung of a higher tier, else the top. `FloorRouter::new(inner, usable, hint)` lifts any routed or escalated rung below the floor (ranked by tier, effort, advisor) to it, with a policy reason; higher rungs pass through (test: src/lib.rs::floor_tests::floor_picks_the_cheapest_rung_of_the_card_tier_at_or_above_its_effort, src/lib.rs::floor_tests::floor_router_lifts_low_routes_and_keeps_higher_ones).
- `FloorRouter::per_node(inner, usable, hints)` (M8 part C, 2026-12-14): one floor per `RouteInput.node` (`#[serde(default)]` `Option<NodeId>`), no floor for other nodes or `node: None`; `floor_of`, `node_floors` expose them (test: src/lib.rs::floor_tests::per_node_floors_lift_only_their_own_node).

## Invariants
- LADDER starts at NoLlm, ends at fable/high, tiers never go down (check: src/lib.rs::tests::ladder_starts_without_llm_and_ends_at_fable)
- Every advisor rung of LADDER must be a valid aos-llm pair and every model rung an accepted effort; checked by the dev-only consumer aos-llm: `crates/aos-llm/tests/ladder.rs` (T-0025, verified). aos-llm is a test-only dependent; no production edge (see [aos-llm](aos-llm.md)).
- LADDER is kept unchanged (including the advisor rung) because that test reads it.

## Decisions
- 2026-12-08 (M4 part C): the advisor rung is usable through the `advisor_ok` predicate; the kernel maps `choice.advisor` to a `ModelRef` and calls `AgentLoop::with_advisor` (test: crates/aos-kernel/tests/solve.rs::advisor_rung_sends_the_advisor_model).

- 2026-12-09 (M4 part B): statistical router wraps the policy; pooled-bucket fallback proposed in [ADR-0020](../decisions/ADR-0020-pooled-routing-buckets.md).

## Status
M3 slice: complexity table and adjustments. M4: statistics buckets, Beta-posterior cost rule,
5% exploration, advisor rung, pooled fallback (done).
