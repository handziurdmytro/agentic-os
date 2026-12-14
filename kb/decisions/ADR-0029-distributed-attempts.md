---
id: adr-0029-distributed-attempts
type: adr
title: Distributed attempts over the work queue, workers share the repo path and the event store
summary: The kernel publishes each attempt as an AttemptJob on aos.attempts; workers run it in a worktree from the base snapshot, log and publish a report with the patch; redelivery resumes or restarts.
tags: [decision, kernel, distributed, bus, aos-kernel, aos-cli, aos-bus]
related: [adr-0030-mcp-credential-gateway, aos-kernel, aos-cli, aos-bus, aos-store, adr-0026-parallel-nodes-in-worktrees, adr-0027-node-work-queue, adr-0028-postgres-event-log, adr-0011-per-run-spend-ledger, adr-0019-per-attempt-budget, adr-0025-credential-proxy, adr-0002-event-log-source-of-truth]
sources: [crates/aos-kernel/src/distributed.rs, crates/aos-kernel/src/lib.rs, crates/aos-kernel/tests/distributed.rs, crates/aos-cli/src/distributed.rs, crates/aos-cli/src/main.rs]
status: draft
confidence: verified
last_verified: 2026-12-14@78027f3
decision: proposed
---
# ADR-0029: Distributed attempts

Date: 2026-12-14 · Decision: proposed, awaiting the owner · Deciders: owner, M7 part D

## Context
M7 runs node attempts on worker processes that can die mid-attempt. ADR-0026 already runs each
attempt in a worktree of a workdir snapshot and merges a patch; ADR-0027 gives a leased queue;
ADR-0028 a shared Postgres log.

## Decision
1. Topology for M7: coordinator and workers see the same repository path (same host or shared
   filesystem) and one event store. Distributed mode always uses worktrees: every attempt starts
   from a fresh snapshot commit of the coordinator workdir (refs untouched).
2. Seam `AttemptRunner::run(AttemptJob) -> AttemptReport` (BoxFuture). `LocalKernel::with_runner`
   switches the kernel to it (needs `with_worktrees` and a repo top-level workdir, else the request
   fails); without it nothing changes. `LocalRunner` runs a job in process, `BusRunner` publishes it
   on `aos.attempts` (message id = idempotency key `request:node:attempt`) and polls
   `aos.results.<request>`; both subjects are configurable (`Subjects`).
3. The coordinator keeps planning, routing, context assembly (against its workdir; the job carries
   the rendered task text), and all request-session events. The worker sends back passed, reason,
   cost (agent plus judge), files, the `git diff --binary` patch against the base (hex in JSON),
   judge decisions, check tails and a scope denial; the coordinator logs `capability_denied`,
   `decided`, applies the patch exactly like ADR-0026 (conflict = failed attempt), then `verified`
   and `attempt_recorded`.
4. Spend: the coordinator reserves the attempt cap (ADR-0019 formula) on the request ledger before
   publishing and settles it to the reported cost; a runner error, a result missing after the wait
   (`BusRunner::with_wait`, CLI `--attempt-wait-secs`) or a cancel keeps the full reservation. The
   worker charges its own provider and ledger; each job gets a fresh ledger capped at
   min(job cap, worker remaining), so the job cap is enforced on the worker.
5. Worker loop: pull one job with a lease, extend it every lease/3, run, store the report as
   `attempt_reported {key, report}` at the end of the attempt session, publish it (id
   `<key>:result`), ack. An error or panic becomes a failed report, never a lost job.
6. Idempotency and wake: a job whose report is stored (in its session or a `-w<n>` session) is
   answered from the log without a model call. A redelivered job whose session has events: if the
   deterministic worktree `<jobs dir>/<request>/<node>-<attempt>` exists at the base commit, the
   agent session is resumed there (`AgentLoop::resume`; a completed agent goes straight to verify;
   earlier spend is pre-charged on the job ledger); otherwise the old session gets
   `run_ended {error, "worker lost"}` and a fresh session `<session>-w<delivery>` starts in a new
   worktree.
7. MCP grants with `--distributed` need `--gateway URL` and `AOS_GATEWAY_KEY` (note 2026-12-14,
   M7 part E, ADR-0030: workers call granted tools through `aos gateway` with a per-attempt
   session token; without `--gateway` the refusal stays). Workers run unattended: bwrap without
   network is required and every approval is denied.
8. NATS stays behind the `nats` feature (aos-cli feature `nats` forwards to aos-bus); the default
   binary refuses a nats URL with a rebuild hint. `--bus memory` runs in-process workers only.

## Alternatives
- Workers clone or fetch the repo themselves: needed for real multi-host use, deferred.
- Keep the patch on the shared filesystem instead of the message: the message stays small, but
  the result would depend on a second shared resource.
- A zombie worker (lease lost, still running) can race the rescuer: the shared log turns the second
  append into a `SeqConflict` and the coordinator takes the first report; accepted for M7.

## Addendum (2026-12-14)
The coordinator retires `aos.results.<request>` through `AttemptRunner::finish` when the request ends,
on every exit path of the solve.

## Consequences
- In-process tests cover two workers, an aborted worker (resume), a lost worktree (fresh session),
  duplicate delivery, the worker-side cap and escalation; the live NATS + Postgres test runs only
  with `AOS_TEST_NATS_URL` and `AOS_TEST_PG_URL`.
- Per-request results subjects create one JetStream consumer each (unchecked cleanup).
