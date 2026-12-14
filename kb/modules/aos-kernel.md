---
id: aos-kernel
type: module
title: aos-kernel
summary: LocalKernel::solve - plan, route, attempt, verify, escalate (max 2), one re-plan - in place, in git worktrees, or through an AttemptRunner (bus workers) - under one spend ledger.
tags: [module, kernel]
related: [adr-0029-distributed-attempts, aos-bus, adr-0026-parallel-nodes-in-worktrees, aos-sandbox, adr-0024-capability-enforcement, aos-librarian, adr-0022-context-packs, aos-context, adr-0002-event-log-source-of-truth, adr-0021-request-follow-ups, adr-0004-routing-ladder, adr-0018-jev-first-for-typed-judgments, aos-planner, aos-router, aos-verify, aos-harness]
sources: [crates/aos-kernel/src/distributed.rs, crates/aos-kernel/tests/distributed.rs, crates/aos-kernel/src/parallel.rs, crates/aos-kernel/tests/parallel.rs, crates/aos-kernel/src/lib.rs::outcome_from_events, crates/aos-kernel/src/lib.rs, crates/aos-kernel/Cargo.toml, crates/aos-kernel/tests/solve.rs]
status: active
confidence: verified
last_verified: 2026-12-14@ee67b28
---
# aos-kernel

Entry: `LocalKernel::new(KernelDeps)` and `solve(text, workdir, SolveOpts, observer) -> SolveOutcome` — `crates/aos-kernel/src/lib.rs` (the old `Kernel` trait was removed 2026-12-07).

## Depends on
- aos-bus (Bus, 2026-12-14, distributed attempts), aos-planner, aos-router, aos-verify, aos-harness, aos-store, aos-model (SpendLedger, Decider), aos-sandbox (SandboxId, Sandbox, `remove_worktree`), aos-context, aos-librarian, tokio (select on cancel; `process`, `io-util` for git), futures-util (FuturesUnordered, 2026-12-14), sha2 and tracing (scope check)
- Library crates only: the composition is injected through `KernelDeps`; `agents: AgentFactory` (`Fn(&AttemptEnv {caps, sandbox, root, ledger})` since 2026-12-14: the attempt's `CapabilitySet::for_node` caps so the root adds only granted MCP tools, plus the attempt's sandbox id and root, which is the workdir in place or the worktree) builds a fresh `AgentLoop` per attempt. aos-cli (`crates/aos-cli/src/solve.rs::prepare`) is the composition root.

## Flow
1. Request session id = request id; must be empty (`Error::RequestExists`). Log `request_received`.
   Every plan and re-plan logs `planned` (node ids and titles, plan cost, `replan`, `accepted`; a rejected plan still costs).
   Every attempt ends with `attempt_recorded` (session, model, effort, passed, cost incl. judge decisions, reason, plus bucket fields `kind`, `planned_complexity`, `complexity` as routed, `advisor`), also on cancel or budget stops, which set `interrupted` (test: tests/solve.rs::attempt_recorded_carries_the_routing_bucket, tests/solve.rs::budget_stop_marks_the_attempt_interrupted).
2. Plan (cancellable), re-validate, publish the outcome (`status: running`).
3. Loop over `graph.ready(done).first()` (sequential; parallel below): route, log `node_routed` (event `node`
   set), start session `<request>-<node>-<n>` with task text = request, goal, acceptance, verify
   commands, and the previous verdict reason on retries; verify; log `verified`.
4. Fail: escalate (input `failed_attempts` +1) and retry, at most `MAX_ESCALATIONS` = 2; `None`
   from the router ends early. Exhausted: one re-plan of the remaining work (unpassed nodes marked
   `replaced`); a second exhausted node stops with `failed`.
5. End: log `run_ended` (completed / error / budget_exceeded / cancelled) and return.
   (test: tests/solve.rs::request_log_records_received_routed_verified_in_order)

## Invariants
- One `SpendLedger` per request, shared by the planner and every attempt through the injected
  provider; before each attempt `remaining == 0` stops, and an attempt ending `budget_exceeded`
  or a planner `SpendError::BudgetExceeded` stops with `budget_exceeded`. (test: tests/solve.rs::budget_exhausted_stops_cleanly)
- Escalation starts a fresh session on the next rung. (test: tests/solve.rs::failed_verify_escalates_to_next_rung)
- `SolveOutcome.cost` = planner cost + each attempt's `RunOutcome.spend.cost` (guard decisions included) + its judge decision costs + kernel decision costs, independent of the ledger.
- Each judge decision in a `Verdict` is logged as `decided` (node set) before the attempt's `verified`. (test: tests/solve.rs::judge_decisions_are_logged_and_counted)
- `verified` is true only with status `verified` and every non-replaced node passed.
- An agent error (harness `Err`) is a failed attempt with reason `the agent failed: ...` and no
  verify run; it still escalates.
- Only the request-session `run_ended` append failure turns into `Err`; other errors end the
  request as `failed` with `detail`.
- Observer gets `Progress::Event` for request and attempt events and `Progress::Outcome` snapshots.

## Rebuilding an outcome (`outcome_from_events(request, events)`, pure)
- Equals the live `SolveOutcome` for the same request session: nodes and titles from `planned`, a
  re-plan marks unpassed nodes `replaced`, attempts from `attempt_recorded`, cost = planner costs +
  attempt costs + `decided` costs outside an attempt (complexity, next_step), status and detail from
  `run_ended`, `verified` as in `solve`.
  (test: tests/solve.rs::rebuilt_outcome_equals_live_for_a_verified_run, rebuilt_outcome_equals_live_for_an_escalated_run, rebuilt_outcome_equals_live_for_a_failed_replanned_run, rebuilt_outcome_equals_live_with_kernel_decisions)
- No `run_ended` means interrupted: status `failed`, detail `interrupted` (no existing status fits a
  crashed run; `running` would lie), `verified` false. (test: tests/solve.rs::rebuilt_outcome_without_run_ended_is_interrupted)
- Logs written before `planned` existed rebuild with no nodes; the caller treats them as best effort.

## Rust gate (`SolveOpts.rust_gate`, default true)
- When the workdir root has `Cargo.toml`, each attempt gets a node copy whose verify list has `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings` appended unless an equivalent (`cargo fmt ... --check`, `cargo clippy ... -D warnings`) is present; the copy feeds both the node prompt and the verifier. No `Cargo.toml`: nothing is added. (test: tests/solve.rs::rust_gate_appends_commands_and_formats_before_verify, rust_gate_skips_non_cargo_workdir, rust_gate_does_not_duplicate_equivalent_commands)
- After the agent ends and before verification the kernel calls `Verifier::format` (`cargo fmt` in the verify sandbox, result ignored, races cancel). (test: tests/solve.rs::rust_gate_appends_commands_and_formats_before_verify)
- `rust_gate: false` changes nothing. (test: tests/solve.rs::rust_gate_off_leaves_commands_and_files_alone)

## Decision points (ADR-0018; `LocalKernel::with_decider`, default none)
- Complexity (Score `complexity`, 5 levels `COMPLEXITY_LEVELS`, evidence title/goal/acceptance), asked
  once per node before routing, only when the planner said 1..=3. Routes on the decided level only if it
  is at least planner + 2 with p >= 0.8 (`COMPLEXITY_THRESHOLD`); never lowers. Error -> planner value. The `decided` value
  carries `planner`, `decided`, `routed`. (test: tests/solve.rs::complexity_check_only_raises (pins 0.79 vs 0.8), complexity_check_skips_high_planner_values)
- Escalate-or-replan (Choice `next_step`: `retry_higher` | `replan`; evidence goal, acceptance, reason,
  check tails) after each failed attempt that would escalate, only while the replan is unused.
  P(replan) >= 0.6 replans now; anything else, an error included, escalates as before. Value carries
  `replan`. (test: tests/solve.rs::replan_decision_replans_before_escalating, retry_higher_or_weak_replan_escalates, decider_error_keeps_todays_behaviour, next_step_not_asked_once_replan_is_used)
- Both log `decided` (node set) in the request session; an error logs `{kind: error}` with p 0 and
  cost 0. Decision cost goes to `SolveOutcome.cost`, not to an attempt.
- Decider calls (complexity, next_step) race `SolveOpts.cancel` and end the solve `Cancelled` (tests/solve.rs::cancel_during_complexity_question_returns_cancelled); the verifier judge already races it in the verify step.

## Decisions
- 2026-12-08: Rust gate in the kernel, because the 2026-12-08 eval (evals/results/2026-12-08-*-rescored.jsonl) had nodes verified by AOS that failed fmt and clippy. Same day: complexity raise threshold 0.6 -> 0.8, because the eval routed a simple rename to opus at p=0.61 and 0.68 ($0.08 vs ~$0.003 on haiku). 2026-12-08: `attempt_recorded` carries the routing bucket and an `interrupted` flag, so the statistical router can aggregate from the log (M4 part A). 2026-12-09 (M4 part B): the kernel calls `Router::route_with_reason` for the first rung and logs `NodeRouted { source, expected_cost, observations }`; escalated rungs log source `policy`, and a zero expected cost is replaced by `SolveOpts.expected_cost`. The attempt cap still uses the `SolveOpts.expected_cost` fn pointer, not the router's c_k, which a fn pointer cannot carry. (test: crates/aos-kernel/tests/solve.rs::node_routed_carries_the_policy_source, crates/aos-kernel/tests/solve.rs::node_routed_carries_the_stats_source)

## Follow-ups (ADR-0021, 2026-12-09)
- `LocalKernel::follow_up(text, workdir, opts, observer)` continues an ended request (`opts.request`) in the same session, seq continued; `RequestNotFound` / `RequestNotEnded` otherwise. Logs `follow_up_received`, charges the earlier cost (`reserve_unmetered` + settle) before any model call, plans with `PlanRequest.passed` = earlier passed ids, runs `drive`, ends with `run_ended`. (test: crates/aos-kernel/tests/solve.rs::follow_up_after_a_verified_request_runs_a_new_round_in_the_same_session, crates/aos-kernel/tests/solve.rs::follow_up_refuses_unknown_and_unfinished_requests, crates/aos-kernel/tests/solve.rs::follow_up_whose_earlier_cost_exceeds_the_cap_ends_on_the_budget)
- `check_plan` (plan and re-plan of every round): `validate_against` with all taken ids, plus no dep on a taken id that did not pass; a first `solve` has no taken ids, so it equals `validate`. (test: crates/aos-kernel/tests/solve.rs::follow_up_plan_reusing_an_earlier_id_is_an_invalid_plan)
- `outcome_from_events`: `follow_up_received` marks unpassed nodes replaced, status `planning`, detail cleared, and needs a later `run_ended`. (test: crates/aos-kernel/tests/solve.rs::follow_up_after_a_failed_request_replaces_the_failed_nodes)
- `request_workdir(log, request)`: `request_received.workdir`, else the first attempt session's `session_started.workdir`, else `None` (test: crates/aos-kernel/tests/solve.rs::request_received_carries_the_workdir; the fallback is unchecked).
- Decision 2026-12-09: follow-ups reuse the request session and carry spend (ADR-0021, proposed).

## Context packs (M5 part C, ADR-0022)
- `KernelDeps.context: Option<Arc<dyn ContextAssembler>>`. Each attempt (first rung, escalation, re-planned node, follow-up round) calls `assemble(ContextQuery {node (gated copy), request_text, workdir, model}, budget)` with `SolveOpts.context_budgets.for_tier(choice.tier)` (haiku 8_000, sonnet 16_000, opus 24_000, fable 32_000) and logs `context_assembled` on the node after `node_routed`, before the attempt session (test: crates/aos-kernel/tests/solve.rs::context_assembled_is_logged_per_attempt_with_the_tier_budget).
- `task_text` = overall request, then `ContextPack::render()` (only with at least one item), then the node text (test: crates/aos-kernel/tests/solve.rs::task_text_carries_the_context_section_before_the_node_text).
- Assembler error: the event carries `error`, empty items, and the attempt runs without context (test: crates/aos-kernel/tests/solve.rs::assembler_error_is_logged_and_the_attempt_still_runs). No assembler: no event, task text unchanged (test: crates/aos-kernel/tests/solve.rs::no_assembler_logs_no_context_event).
- Worst-case input is per-tier input: `attempt_input(opts, tier)` = max(`attempt_input_tokens` 20_000, tier context budget + `CONTEXT_INPUT_OVERHEAD` 8_000), or just 20_000 when the tier budget is 0, giving haiku 20k, sonnet 24k, opus 32k, fable 40k; a flat 40_000 would push the opus worst case to about $0.64, over a $0.60 eval run cap (test: crates/aos-kernel/tests/solve.rs::context_budgets_default_by_tier_and_fit_the_input_assumption). Assembly is not raced against cancel; a cancel lands in the agent start right after.

## Write scope (M6 part A, ADR-0024)
- Each attempt's `AgentLoop` gets `with_capabilities(CapabilitySet::for_node(node, &SolveOpts.granted))` (`granted` default empty); the task text lists non-empty `scope.write` after the verify commands. (test: crates/aos-kernel/tests/solve.rs::a_write_outside_the_node_scope_is_denied_in_its_attempt)
- Post-attempt check (`src/scope_guard.rs`, nodes that restrict writes): `WorkdirSnapshot::take` before the agent (`git status --porcelain -z --untracked-files=all` under the workdir prefix, sha256 plus bytes and permissions of each dirty path; git runs with `--literal-pathspecs`, `GIT_OPTIONAL_LOCKS=0`, `core.fsmonitor=false`); `enforce` right after the agent for every run outcome, before `cargo fmt` and verify: changed = dirty now and clean before, or dirty before with a new digest; out-of-scope ones are reverted (snapshot bytes / `git checkout HEAD --` / remove and unstage new files, prune empty dirs; never through a symlinked parent), `capability_denied {call_id: "attempt", tool: "scope_check"}` goes to the request session and the reason fails the attempt without verify (escalates). A status failure after the attempt fails it (fail closed). Not a git repo: `tracing::info`, no check (gap). Gitignored paths are invisible (gap). (test: crates/aos-kernel/tests/solve.rs::sandboxed_writes_outside_the_scope_are_reverted_and_fail_the_attempt, crates/aos-kernel/tests/solve.rs::sandboxed_writes_inside_the_scope_pass, crates/aos-kernel/tests/solve.rs::dirty_files_outside_the_scope_that_the_attempt_left_alone_stay, crates/aos-kernel/src/scope_guard.rs::tests::status_records_keep_both_rename_paths, crates/aos-kernel/src/scope_guard.rs::tests::restore_refuses_a_symlinked_parent)
## Parallel nodes (M7 part A, 2026-12-14, ADR-0026; `src/parallel.rs`)
- `SolveOpts.parallel` (default 1, clamp `MAX_PARALLEL` 8) runs in parallel only with `LocalKernel::with_worktrees(WorktreeDeps {sandbox, spec, dir})` and a workdir that is its repo's top level (else sequential, `tracing::info`); 1 creates nothing (test: crates/aos-kernel/tests/parallel.rs::parallel_one_runs_in_place_and_creates_no_worktree).
- `run_parallel` starts ready nodes in planner order while fewer than N run and `scopes_may_overlap` is false against each running one (empty scope overlaps all; globs overlap unless literal leading dirs diverge) (test: crates/aos-kernel/src/parallel.rs::tests::equal_prefix_dir_and_wildcards_overlap, crates/aos-kernel/tests/parallel.rs::two_disjoint_nodes_run_at_once_and_both_merge_without_touching_refs, crates/aos-kernel/tests/parallel.rs::overlapping_scopes_run_one_after_the_other, crates/aos-kernel/tests/parallel.rs::a_node_with_an_empty_write_scope_runs_alone). A failed node stops new starts; running ones drain, then the usual re-plan.
- Each attempt: snapshot commit (temp index, HEAD parent, refs untouched) under the merge lock, worktree `<dir>/<request>/<node>-<attempt>`, attempt in it, on pass `NodeMerged {files}` after a clean `git apply` into the workdir, then `verified`; a refused patch fails it with `merge conflict: <files>` and escalates from a fresh snapshot (test: crates/aos-kernel/tests/parallel.rs::a_merge_conflict_fails_the_attempt_and_the_retry_merges_from_a_fresh_snapshot). The worktree is destroyed after every attempt (test: crates/aos-kernel/tests/parallel.rs::worktrees_are_removed_after_a_failed_request, crates/aos-kernel/tests/parallel.rs::worktrees_are_removed_after_a_cancel); an `owner` pid file lets the next parallel solve prune dead request dirs (test: crates/aos-kernel/tests/parallel.rs::a_leftover_worktree_from_a_crash_is_pruned_on_the_next_solve).
- `Run` state is shared by concurrent node futures in one task: `seq` behind a tokio mutex held across the append (events stay contiguous), outcome behind a std mutex never held across an await. In parallel mode an internal `CancelToken` is fed from `SolveOpts.cancel` and cancelled by the first `Stop`. Hazards: per-attempt caps (`begin_attempt`) are skipped in parallel mode (one ledger slot; request cap still holds); N cargo builds = N target dirs and N times the memory (unchecked).
## Distributed attempts (M7 part D, 2026-12-14, ADR-0029; `src/distributed.rs`)
- `LocalKernel::with_runner(Arc<dyn AttemptRunner>)` sends every attempt as an `AttemptJob` (key `request:node:attempt`, session, gated node, rendered task, rung, granted caps, base snapshot commit, repo path, `AttemptBudget {cap, max_turns, max_output_tokens}`, rust_gate) and logs the returned `AttemptReport` as today (`capability_denied`, `decided`, `node_merged` after `Lanes::apply`, `verified`, `attempt_recorded` with the report's session); needs `with_worktrees` and a repo top-level workdir, else the request fails (test: crates/aos-kernel/tests/distributed.rs::distributed_attempts_refuse_a_workdir_that_is_not_a_repo_top_level). Without a runner nothing changes.
- Coordinator spend: `reserve_unmetered(cap)` before the job, settle to `report.cost`; runner error, missing result or cancel keep the reservation (test: crates/aos-kernel/tests/distributed.rs::duplicate_delivery_of_a_finished_job_does_not_run_the_model_again checks the reservation is held during the attempt and settled after).
- `LocalRunner::run_delivery(job, delivery)`: stored `attempt_reported` -> returned without a model call; else fresh worktree `<dir>/<request>/<node>-<attempt>` at the base, agent on a per-job `SpendLedger` (min(job cap, runner ledger remaining), passed as `AttemptEnv.ledger`), clean-snapshot scope check, fmt, verify, `git diff --binary` vs base, worktree removed, report appended to the session (tests: tests/distributed.rs::the_per_attempt_cap_is_enforced_on_the_worker, tests/distributed.rs::a_failed_attempt_escalates_through_the_bus).
- Wake: session with events and the worktree at the base -> `AgentLoop::resume` there (completed agent -> verify only; earlier spend pre-charged); else `run_ended {error, WORKER_LOST}` in the old session and a fresh `<session>-w<delivery>` (tests: tests/distributed.rs::an_aborted_worker_is_woken_by_another_that_resumes_its_session, tests/distributed.rs::a_lost_worker_without_its_worktree_restarts_in_a_fresh_session).
- `Worker` pulls one job per lane, extends the lease every lease/3, turns errors and panics (`catch_unwind`) into failed reports, publishes `<key>:result` on `Subjects.results.<request>`, acks (test: tests/distributed.rs::coordinator_and_two_workers_solve_two_nodes_and_merge_both). `BusRunner` polls results (default 100 ms) into a shared inbox keyed by job id. Live NATS + Postgres: tests/distributed.rs::live_nats_and_postgres_finish_a_request_after_a_worker_is_killed (skips without `AOS_TEST_NATS_URL` and `AOS_TEST_PG_URL`). Hazard: a zombie worker can race its rescuer (SeqConflict on the shared session; unchecked).
- Gap: no resume of a request after a crash.

## Librarian (M5 part D, 2026-12-13; `LocalKernel::with_librarian`, default none; impl in [aos-librarian](aos-librarian.md))
- In `Run::finish`, after status/verified/detail are final and before `run_ended`, only for `Completed` or `Error` ends (never cancel or budget stops), and only when a node of this round (`outcome.nodes[round_start..]`, kinds from the round's graphs) has a failed attempt, or the round failed with at least one attempt. Calls `record(input, ledger.remaining())`, raced against cancel (error `cancelled`), and logs `lessons_recorded` (no node). An `Err` becomes the event's `error` with cost 0; an append failure is ignored; the outcome status never changes. (test: crates/aos-kernel/tests/solve.rs::no_failed_attempt_means_no_librarian_call_and_no_event, crates/aos-kernel/tests/solve.rs::librarian_gets_this_rounds_attempts_and_its_cost_counts, crates/aos-kernel/tests/solve.rs::budget_stop_skips_the_librarian, crates/aos-kernel/tests/solve.rs::follow_up_round_without_failures_does_not_call_the_librarian, crates/aos-kernel/tests/solve.rs::malformed_librarian_output_is_logged_and_the_outcome_stands)
- `report.cost` goes to `SolveOutcome.cost`; `outcome_from_events` adds `lessons_recorded.cost`, so a follow-up charges it as earlier spend. (test: crates/aos-kernel/tests/solve.rs::a_lesson_from_a_failed_attempt_reaches_the_next_context_pack, crates/aos-kernel/tests/solve.rs::librarian_is_skipped_when_its_worst_case_call_does_not_fit)

## Attempt budget (M4 part D, ADR-0019)
- Each attempt runs inside `SpendLedger::begin_attempt(cap)` with `cap = min(remaining, max(worst, typical))`: `typical` = `default_expected_cost(choice) * attempt_multiplier` (haiku $0.01, sonnet $0.05, opus $0.10, fable $0.30 per expected attempt, an advisor adds its tier; multiplier 3), `worst` = one worst-case call from `KernelDeps.pricing` (`ModelProvider::worst_case_cost` at `attempt_input(opts, tier)` (20k to 40k by tier since 2026-12-13) and `max_output_tokens`; no provider or `None` gives 0, so only `typical` counts). (test: crates/aos-kernel/tests/solve.rs::attempt_cap_is_computed_per_rung, crates/aos-kernel/tests/solve.rs::worst_case_single_call_comes_from_the_provider, crates/aos-kernel/tests/solve.rs::attempt_cap_without_a_provider_is_the_expected_cost_part_only)
- Own cap hit (`cap < remaining` and the ledger refused a reservation over it): the attempt ends FAILED with reason "attempt budget exceeded ($X of $Y)", not interrupted, and escalates; `AttemptRecorded.budget` logs the cap; prices live only in aos-llm ([aos-llm-cost](aos-llm-cost.md)); hazard: an advisor rung's worst-case call is several times its typical cost (advisor `max_uses` 3). The request cap hit stays `Stop::Budget` and the attempt is `interrupted`. (test: crates/aos-kernel/tests/solve.rs::attempt_over_its_own_cap_fails_and_the_next_rung_runs, crates/aos-kernel/tests/solve.rs::request_cap_inside_a_roomy_attempt_cap_still_ends_the_request)
- Budget fit: before each attempt (the first route and every escalation) `fit_rung` skips rungs whose `worst_case_single_call` exceeds the ledger remainder, taking the next rung up via `Router::escalate`; the rung used then logs `NodeRouted.source` `budget` (the skipped rungs are not listed). Nothing fitting ends the request with the same `Stop::Budget` as an exhausted ledger. Unknown pricing (`None`, cost 0) skips nothing. StatsRouter picks go through the same filter. (test: crates/aos-kernel/tests/solve.rs::escalation_skips_a_rung_whose_worst_call_exceeds_the_remaining_budget, crates/aos-kernel/tests/solve.rs::first_route_skips_an_unaffordable_start_rung, crates/aos-kernel/tests/solve.rs::nothing_that_fits_ends_the_request_on_the_budget, crates/aos-kernel/tests/solve.rs::unknown_pricing_does_not_skip_any_rung)
- Decisions: 2026-12-09 (M4 part D): per-attempt caps are enforced by the shared ledger, not by the agent loop; `KernelDeps.pricing` is an `Option<Arc<dyn ModelProvider>>` next to the `provider` id.
- Decisions: 2026-12-09: a rung whose worst-case single call does not fit the request remainder is skipped upward instead of failing the request; the event carries source `budget`, not a skipped list (`RouteSource::Budget` in aos-router).
- Decision 2026-12-13 (M5 part B): `Run::plan_request` builds `PlanRequest.repo_map` from the workdir with `aos_planner::repo_map` (12000-byte cap) for the first plan, re-plans and follow-up rounds, so the planner sees files earlier nodes created. (test: crates/aos-kernel/tests/solve.rs::planner_receives_a_repo_map_of_the_workdir)
