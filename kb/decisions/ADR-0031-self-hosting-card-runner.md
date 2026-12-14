---
id: adr-0031-self-hosting-card-runner
type: adr
title: Self-hosting card runner - aos card run executes one task card as a one-node plan
summary: aos card run maps one card to a TaskNode, aos backlog run all ready cards to one graph; no planner, own routing unless --respect-tier; AOS writes attempts, status, report, routing rows; no commit.
tags: [decision, self-hosting, tasks, aos-cli, aos-kernel, aos-sandbox]
related: [adr-0004-routing-ladder, adr-0021-request-follow-ups, adr-0022-context-packs, adr-0024-capability-enforcement, aos-cli, aos-kernel, aos-sandbox, aos-planner, aos-router]
sources: [crates/aos-cli/src/backlog.rs, crates/aos-cli/tests/backlog.rs, crates/aos-kernel/src/card.rs, crates/aos-kernel/tests/card.rs, crates/aos-cli/src/card.rs, crates/aos-cli/tests/card.rs, crates/aos-planner/src/lib.rs, crates/aos-router/src/lib.rs, crates/aos-sandbox/src/local.rs, scripts/task.sh, tasks/schema.json]
status: draft
confidence: verified
last_verified: 2026-12-14@4d3c18f
decision: proposed
---
# ADR-0031: self-hosting card runner

Date: 2026-12-14 · Decision: proposed, awaiting the owner · Deciders: owner, M8 part B

## Context
M8 is "AOS develops AOS from tasks/ and kb/". docs/ARCHITECTURE.md maps the dev harness onto the
pipeline: a card is a TaskNode, its tier/effort/advisor is a router decision, its scope.read,
kb_refs and context budget feed the context assembler, and `/aos-run` bookkeeping (attempts,
status, report, routing row) is librarian + telemetry. Until now only Claude Code ran cards.

## Decision
1. Adapter (`aos_kernel::card`, pure): `TaskCard` mirrors tasks/schema.json field order; unknown
   fields are kept in a flattened map and written after the known keys. `card_node`: goal + "Why:"
   as the goal, acceptance, verify, kb_refs, risk, complexity 1..5 one-to-one (the node range is
   the same), scope.read, scope.write plus `tasks/**` and `kb/**` (the hook rule), no deps (checked
   by the runner instead), budget `max_context_tokens = context_budget_tokens`, which the kernel uses
   as a cap on the tier context budget (test: crates/aos-kernel/src/card.rs::tests::card_maps_to_a_node_with_bookkeeping_scope_budget_and_verify, crates/aos-kernel/tests/card.rs::the_node_context_budget_caps_the_tier_budget).
2. Planner bypass: `aos_planner::FixedPlanner` returns the one-node graph at cost 0; re-planning is
   off (`SolveOpts.replan = false`: no `next_step` question, an exhausted node ends the request
   `failed`), unless `--allow-replan`, which falls back to the LLM planner
   (test: crates/aos-kernel/tests/card.rs::a_fixed_card_plan_runs_without_a_planner_call, crates/aos-kernel/tests/card.rs::replan_off_fails_after_the_ladder_without_asking_next_step).
3. Routing: AOS routes on its own; the card's tier is ignored and the report says so. With
   `--respect-tier` a `FloorRouter` lifts the first rung to the cheapest usable rung of the card's
   tier at or above its effort (else that tier's top rung, else the next tier up)
   (test: crates/aos-router/src/lib.rs::floor_tests::floor_picks_the_cheapest_rung_of_the_card_tier_at_or_above_its_effort, crates/aos-cli/tests/card.rs::respect_tier_sets_the_floor_of_the_first_rung).
4. Bookkeeping by the runner, deterministic, through `scripts/task.sh` when it exists (validate,
   set-status, attempt, done), else direct JSON writes in schema order: deps must be `done` before
   any model call; status `in_progress` during the run; one `attempts[]` entry per AOS attempt (tier
   from the model id); `done` when verified (`task.sh done` only when no other card is active in
   `.aos/active-task`), `blocked` when the ladder is exhausted, the previous status on a budget stop
   or cancel; `tasks/reports/T-NNNN.md` rendered from the template's `##` sections; one
   `kb/routing/log.jsonl` row per attempt with `"runner":"aos"` appended. No git commit
   (test: crates/aos-cli/tests/card.rs::a_verified_card_run_with_the_repo_task_script_records_everything, crates/aos-cli/tests/card.rs::a_failed_ladder_blocks_the_card_and_records_every_attempt, crates/aos-cli/tests/card.rs::unfinished_deps_are_refused_before_any_model_call).
5. Sandbox env: `--sandbox-env NAME=VALUE` reaches every sandboxed command in both LocalSandbox
   modes; secret-like names are refused; card runs default to `CARGO_BUILD_JOBS=2` because parallel
   cargo builds of this workspace ran the host out of memory
   (test: crates/aos-sandbox/tests/local.rs::env_passthrough_refuses_secret_reserved_and_malformed_names).

## Consequences
- The report is mechanical: Decisions, Gotchas and Context gaps come from the run, not from an
  agent's judgment; Follow-ups stay "none". The owner or the librarian refines it before commit.
- The routing log now mixes Claude Code rows and AOS rows; `runner` tells them apart (older rows
  have no `runner`).
- Self-hosting builds share one target dir in place; `--parallel` is accepted and ignored by `card run`.

## Backlog (M8 part C, 2026-12-14, amendment, proposed)
6. `aos backlog run` runs every ready `todo` card (filters `--milestone`, `--cards`, `--max-cards`)
   as ONE request: node ids = card ids, node deps = card deps inside the selection; a card whose dep
   is neither `done` nor selected is skipped with its reason; an unknown dep or a cycle fails before
   any model call; `--dry-run` prints the graph, floors, waves and skipped cards and changes nothing
   (test: crates/aos-kernel/src/card.rs::tests::backlog_deps_outside_the_selection_skip_and_cascade, crates/aos-cli/tests/backlog.rs::dry_run_prints_the_graph_and_skipped_cards_without_calls_or_changes).
7. Same kernel path as `card run` (FixedPlanner, replan off unless `--allow-replan`, `--respect-tier`
   as a per-node `FloorRouter`), plus `SolveOpts.keep_going`: a blocked card stops only its
   dependants (they stay `todo`), independent cards go on. One spend cap covers the backlog; on a
   budget stop running nodes end as today and untouched cards stay `todo`
   (test: crates/aos-cli/tests/backlog.rs::a_blocked_card_skips_its_dependant_while_an_independent_card_is_done, crates/aos-cli/tests/backlog.rs::a_budget_stop_leaves_untouched_cards_todo).
8. Bookkeeping per card is the `card run` code (`card::book`), run when the node ends, serialized
   through one channel consumer, never by the agent.
9. `--parallel N` uses the ADR-0026 lanes with `SolveOpts.shared_write = [tasks/**, kb/**]`: the
   overlap check ignores exactly those two globs, otherwise every card (all carry them after
   `card_node`) would run alone. Safe because the agent is told not to edit cards, reports or kb/,
   AOS writes them itself after the node, serialized, in the main workdir (never in a lane), and a
   lane patch that touches the same file anyway fails at apply time like any ADR-0026 conflict. A
   card that itself declares `kb/**` loses that glob from the check too (accepted)
   (test: crates/aos-cli/tests/backlog.rs::parallel_two_runs_cards_with_disjoint_scopes_at_once).
- With `--allow-replan` the first exhausted card triggers the usual one re-plan of the whole
  request; replacement nodes are not cards and get no bookkeeping.

## Alternatives
- Feeding the card text to the planner: costs a planner call and may split or rewrite the card,
  which only aos-planner (the agent) may do.
- Honouring the card tier by default: would make the measurement "AOS vs. the planner's guess"
  impossible; the floor stays opt-in.

## Self-hosting eval
`evals/self/select.sh` selects done cards from git history (complexity <= 3); `evals/run.sh` arms
`aos-self`, `baseline-opus-self` and `reference-self` redo them in detached worktrees at the parent
commit and judge them by the card's own verify commands, scope and a no-new-comments lint. See
evals/README.md, "Self-hosting eval (M8)".
