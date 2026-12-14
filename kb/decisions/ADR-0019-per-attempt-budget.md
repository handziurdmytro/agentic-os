---
id: adr-0019-per-attempt-budget
type: adr
title: Per-attempt spend budget inside the per-run ledger
summary: Each kernel attempt runs under a cap of max(one worst-case call, 3 x expected tier cost) within the request remainder; its own cap fails the attempt and escalates, the request cap ends the request.
tags: [decision, budget, aos-kernel, aos-model, money]
related: [adr-0022-context-packs, adr-0011-per-run-spend-ledger, adr-0004-routing-ladder, aos-kernel, aos-model, aos-llm-cost, aos-llm-provider, aos-core]
sources: [crates/aos-model/src/spend.rs::SpendLedger::headroom, crates/aos-llm/src/cost.rs::fitting_max_tokens, crates/aos-kernel/tests/solve.rs::budget_stopped_attempt_whose_verify_passes_is_verified, crates/aos-llm/tests/messages.rs::call_over_the_budget_is_sent_with_lowered_max_tokens, crates/aos-model/src/spend.rs::SpendLedger::begin_attempt, crates/aos-kernel/src/lib.rs::attempt_cap, crates/aos-kernel/src/lib.rs::default_expected_cost, crates/aos-model/src/provider.rs::ModelProvider, crates/aos-kernel/tests/solve.rs::attempt_over_its_own_cap_fails_and_the_next_rung_runs, crates/aos-core/src/event.rs::EventKind]
status: active
confidence: inferred
last_verified: 2026-12-09@8a5e8f0
decision: proposed
---
# ADR-0019: Per-attempt spend budget inside the per-run ledger

Date: 2026-12-09 · Decision: proposed, awaiting the owner · Deciders: owner, M4 part D · Amends: ADR-0011

## Context
ADR-0011 caps a whole run. One runaway attempt on an expensive rung can spend most of that cap before the ladder escalates, so cost per verified task suffers. M4 part D adds a cap per attempt.

## Decision
1. `SpendLedger::begin_attempt(cap)` opens one attempt scope on the shared ledger. A reservation that would take the scope above its cap is refused; settlements roll into the scope and the ledger. The run cap of ADR-0011 is unchanged and still checked.
2. The kernel sets `cap = min(request remaining, max(worst, typical))`. `typical` = expected cost of the choice x 3, where the expected cost per attempt is haiku $0.01, sonnet $0.05, opus $0.10, fable $0.30 (an advisor adds its tier's figure). `worst` = one worst-case call of the choice from `ModelProvider::worst_case_cost`, so an attempt can always afford one call.
3. Prices are not duplicated: the worst-case figure comes from the provider seam, implemented in aos-llm from its cost table. Without a provider the cap uses `typical` only.
4. An attempt that hits its own cap ends FAILED with reason "attempt budget exceeded ($X of $Y)" and the kernel escalates as for any failed attempt. Hitting the request cap is unchanged: the request ends budget-exceeded and the attempt is `interrupted`. Both cases now run verification first (item 9).
5. `AttemptRecorded.budget` records the cap.
6. Before an attempt the kernel skips rungs whose one worst-case call exceeds the request remainder and takes the next rung up that fits (logged as `NodeRouted` source `budget`); if none fits the request ends budget-exceeded.
7. Advisor iterations are priced and settled on usage (see [aos-llm-cost](../modules/aos-llm-cost.md)), so ADR-0011 item 8's "advisor requests settle at the full reservation" no longer holds when the response carries `iterations`.
8. 2026-12-13 (M5 part C, ADR-0022): the worst-case single call uses per-tier input: `attempt_input(opts, tier)` = max(`attempt_input_tokens` 20_000, tier context budget + `CONTEXT_INPUT_OVERHEAD` 8_000), or just 20_000 when the tier budget is 0, giving haiku 20k, sonnet 24k, opus 32k, fable 40k, so each rung covers its own context pack plus the task text without inflating the cheaper rungs.
9. Amendment 2026-12-14 (first live self-hosting eval: three card runs ended "attempt budget exceeded" at a few cents spent, yet every card's verify passed in its worktree afterwards, so 3/3 work was reported 0/3):
   a. A budget stop (own cap or request cap) no longer skips verification. The deterministic part (scope check, `cargo fmt`, verify commands) always runs; the judge runs only if the request ledger can afford it (the decider's reservation is refused before I/O otherwise), and a budget refusal gives the unverified reason "verify commands passed; judge skipped: budget" unless the judge is `none`. Verify passing (judge passed or none) passes the attempt; the attempt reason keeps the stop reason ("attempt budget exceeded ($X of $Y); verify passed"). Failing verify after an own-cap stop escalates as before; after a request-cap stop the request still ends budget-exceeded with the attempt `interrupted`.
   b. Reservation fit (amends ADR-0011 item 3, whose accepted text is left as is): when a call's worst case does not fit `SpendLedger::headroom()` (the request remainder or the open attempt scope's, whichever is smaller), the adapter lowers that call's `max_tokens` to the largest value whose worst case fits, if that is at least `MIN_CLAMPED_MAX_TOKENS` 2048; below the floor it refuses as before. The output-only pre-check uses `min(max_tokens, 2048)`. Reserve before I/O, settle on usage and `count_tokens` input are unchanged; nothing but `max_tokens` changes in the sent request. Sources: crates/aos-llm/src/messages.rs::MessagesClient::reserve, crates/aos-llm/src/cost.rs::fitting_max_tokens, crates/aos-kernel/src/lib.rs::after_budget_stop.
   c. Rung fit follows the reservation fit: item 6 measures a rung by its worst-case call at `min(max_output_tokens, MIN_CLAMPED_MAX_TOKENS)`, the smallest call the adapter would still send (the constant lives in aos-model). Without this, the 2026-12-14 self-hosting rerun ended every request after one haiku attempt because a sonnet call at 16000 output tokens did not fit the $0.23 left. Sources: crates/aos-kernel/src/lib.rs::Kernel::fit_rung, crates/aos-kernel/tests/solve.rs::rung_fits_when_its_floor_call_fits_though_the_full_call_does_not.

## Consequences
- A cheap rung cannot burn the run budget on one bad attempt.
- An advisor rung's cap is its worst case, several times its typical cost, because the advisor allows 3 uses.
- The defaults are first guesses, not measured; tune them with the eval.

## Alternatives considered
- A fixed fraction of the request budget: ignores the tier and starves cheap runs of nothing while letting an opus attempt take most of it.
- Enforcing the cap in the agent loop: the ledger already sees every reservation and settlement.
- A price table in the kernel: duplicates aos-llm and drifts from it.

## Revisit when
- The eval shows attempts failing on their own cap that would have passed (seen 2026-12-14; answered by item 9).
- The `iterations` shape is recorded live ([api-advisor-iterations-shape-unverified](../gotchas/api-advisor-iterations-shape-unverified.md)).
- Nodes run in parallel: one active attempt scope per ledger no longer fits.
