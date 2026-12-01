---
id: adr-0013-event-vocabulary-tool-call-protocol
type: adr
title: Event vocabulary and tool-call protocol for sessions
summary: Messages stored as raw ChatMessage JSON; ToolStarted precedes every tool run; a started call without a result is never re-run on resume; tool failures are is_error results; config fixed per session.
tags: [decision, event-log, tools, resume, harness, aos-core]
related: [adr-0002-event-log-source-of-truth, adr-0009-provider-neutral-model-seam, adr-0011-per-run-spend-ledger, adr-0012-sqlite-event-log-schema-v1, aos-core, aos-harness, invariants, api-thinking-blocks-model-bound]
sources: [tasks/T-0037.json, tasks/T-0040.json, tasks/T-0042.json, tasks/T-0046.json, tasks/T-0048.json, crates/aos-core/src/event.rs, crates/aos-core/src/lib.rs, crates/aos-harness/src/agent.rs, crates/aos-harness/tests/agent.rs, CLAUDE.md]
status: draft
confidence: verified
last_verified: 2026-12-01@0b6743a
decision: proposed
---
# ADR-0013: Event vocabulary and tool-call protocol for sessions

Date: 2026-11-30 · Decision: proposed (owner not yet asked) · Deciders: aos-librarian drafting from cards T-0037, T-0040, T-0042, T-0046, T-0048

## Context
ADR-0002 makes events the only state. A session is one conversation with one model and one tool
set; the harness must rebuild it from the log after a crash, possibly in another process. Two
hazards drive the protocol: a tool with side effects may have run when the process died, and a
resumed request must match what a live run would have sent. Also, `aos-core` cannot depend on
`aos-model` (I6), so the event types cannot name `ChatMessage`.

## Decision
1. Messages in events are raw JSON. `ModelResponded.message` is a serialized `aos_model::ChatMessage`
   with role assistant, kept verbatim including opaque parts. `aos-core` stores it as a JSON value.
   The harness projection decodes it and rejects a non-assistant role as `CorruptLog` (T-0042).
2. Turn numbers are 1-based and count across the whole session, not per invocation (T-0037).
3. Tool protocol, per assistant tool call, in this order: `ToolStarted { call_id, name, input }` is
   appended before the tool runs; for an Irreversible tool, `ToolApproval` is appended; then
   `ToolFinished { call_id, content, is_error }`. Results are sent back to the model in call order.
4. A call with `ToolStarted` and no `ToolFinished` is never executed again. On resume it gets
   `ToolFinished { is_error: true }` with text saying it was interrupted and may or may not have had
   effect (T-0048). A call with no `ToolStarted` goes through normal dispatch.
5. Tool failures never abort a run. An unknown tool, a denial, bad input, or an `Err` from a tool
   becomes `ToolFinished { is_error: true }`, which the model receives as an error tool result (T-0040
   contract, T-0046). Only a model or store failure ends the run with `RunEnded { reason: Error }`.
6. Session configuration is fixed at `SessionStarted`: task, model, effort, workdir, tool names and
   `max_output_tokens` (I8). Resume takes all of them from the log, never from the caller. If the live
   tool set differs from the logged names, resume refuses with `ConfigMismatch("tool set")` (T-0048).
7. Each `ModelResponded` carries the turn's `Spend` and `cost_known`. A provider reporting unknown cost
   sets `cost_known: false` and adds zero; it is never silently treated as free (T-0037, T-0046).
8. Projection ignores kinds it does not use (`RunStarted`, `ToolApproval`, `Unknown`) and sums spend
   over all turns with saturation (T-0042).

## Consequences
- Crash safety depends on the `ToolStarted` append being durable before the tool runs. With
  `synchronous = FULL` (ADR-0012) this holds.
- An interrupted side effect is never repeated automatically. The cost is that the model must check
  state before retrying; the interrupted text asks it to do so.
- Thinking blocks round-trip unchanged because the message is stored verbatim (gotcha
  api-thinking-blocks-model-bound). Switching model mid-session is impossible by construction (I8).
- Adding a new `EventKind` variant is compatible: old readers map it to `Unknown` (I3).
- Spend is part of the replayable state, which lets ADR-0015 charge prior spend on resume.

## Alternatives considered
- Typed `ChatMessage` inside `aos-core`: violates I6 (no dependency on aos-model). Rejected.
- Re-run started calls on resume: may repeat writes or commands. Rejected; no per-tool idempotency
  exists yet.
- Abort the run on the first tool error: loses the model's chance to recover from a stale file or a
  missing match. Rejected (T-0040 contract).
- Allow model or tool set to change on resume: breaks I8 and invalidates the prompt cache
  (gotcha api-cache-invalidators). Rejected.

## Resolved items
- Event order for irreversible calls. Item 3 and the code agree: `ToolStarted`, then `ToolApproval`,
  then `ToolFinished` (read: crates/aos-harness/src/agent.rs::AgentLoop::dispatch; test:
  crates/aos-harness/tests/agent.rs::irreversible_denied_by_default). The doc comment on
  crates/aos-core/src/event.rs::EventKind::ToolApproval says the opposite: approval is appended
  before the call runs, and only `approved: true` may proceed to its `ToolStarted`. Both cannot hold.
  Observed effect of the current order: a call the user denies is logged as started, and a crash
  while the approver is waiting leaves a started call with no result. Resume treats that call as
  interrupted and never re-runs it, so no effect is repeated either way.
- Options: (a) keep the order and change the aos-core doc comment; or (b) move the approval before
  `ToolStarted` for irreversible calls, which changes item 3 and the tests.
  Status: resolved as option (a) on 2026-12-01 (T-0055). The `ToolApproval` doc in
  crates/aos-core/src/event.rs now states `ToolStarted -> ToolApproval -> ToolFinished` and that only
  `approved: true` runs the tool. Item 3 and the code were already in agreement. Option (b) is not
  taken. Raised by T-0046 review on 2026-11-30. Order is pinned by
  crates/aos-harness/tests/resume.rs::resume_runs_unstarted_calls.

## Revisit when
- A tool gets a real idempotency key or a dry-run check; then safe tools may be re-run on resume.
- The M3 kernel takes over attempts; the `RunStarted`/`RunEnded` pair may then need an attempt id.
