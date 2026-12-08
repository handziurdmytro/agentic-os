---
id: aos-kernel
type: module
title: aos-kernel
summary: LocalKernel::solve runs one request end to end - plan, validate, route, agent attempt, verify, escalate (max 2), one re-plan - sequentially under one spend ledger, logging a request session.
tags: [module, kernel]
related: [adr-0002-event-log-source-of-truth, adr-0004-routing-ladder, aos-planner, aos-router, aos-verify, aos-harness]
sources: [crates/aos-kernel/src/lib.rs, crates/aos-kernel/Cargo.toml, crates/aos-kernel/tests/solve.rs]
status: active
confidence: verified
last_verified: 2026-12-07@a49fb38
---
# aos-kernel

Entry: `LocalKernel::new(KernelDeps)` and `solve(text, workdir, SolveOpts, observer) ->
SolveOutcome` — `crates/aos-kernel/src/lib.rs`. The old `Kernel` trait (submit/wake/cancel) was
removed on 2026-12-07; it had no implementation or user.

## Depends on
- aos-planner, aos-router, aos-verify, aos-harness, aos-store, aos-model (SpendLedger), aos-sandbox (SandboxId), tokio (select on cancel)
- Library crates only: the composition (provider, sandbox, store, agent tools) is injected through
  `KernelDeps`; `agents: AgentFactory` builds a fresh `AgentLoop` per attempt. aos-cli
  (`crates/aos-cli/src/solve.rs::prepare`) is the composition root.

## Flow
1. Request session id = request id; must be empty (`Error::RequestExists`). Log `request_received`.
2. Plan (cancellable), re-validate, publish the outcome (`status: running`).
3. Loop over `graph.ready(done).first()` (sequential): route, log `node_routed` (event `node`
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
- `SolveOutcome.cost` = planner cost + each attempt's `RunOutcome.spend.cost` + its judge decision costs, independent of the ledger.
- Each judge decision in a `Verdict` is logged as `decided` (node set) before the attempt's `verified`. (test: tests/solve.rs::judge_decisions_are_logged_and_counted)
- `verified` is true only with status `verified` and every non-replaced node passed.
- An agent error (harness `Err`) is a failed attempt with reason `the agent failed: ...` and no
  verify run; it still escalates.
- Only the request-session `run_ended` append failure turns into `Err`; other errors end the
  request as `failed` with `detail`.
- Observer gets `Progress::Event` for request and attempt events and `Progress::Outcome` snapshots.

## Not done (M3 gaps)
- No parallelism (`max_concurrency`), no worktrees or integrator; all nodes share one workdir.
- No `wake`/resume of a request after a crash; no per-node budgets.
