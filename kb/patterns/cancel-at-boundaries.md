---
id: cancel-at-boundaries
type: pattern
title: How to make an agent step cancellable
summary: Check CancelToken at step boundaries, race only futures that are safe to drop (model send, waits), never race a running tool, and append the end event before returning.
tags: [pattern, rust, async, cancel, harness]
related: [aos-harness, aos-model, tokio-select-macros-feature, trait-seam]
sources: [crates/aos-harness/src/cancel.rs::CancelToken, crates/aos-harness/src/agent.rs, crates/aos-harness/tests/cancel.rs, tasks/T-0068.json, tasks/reports/T-0068.md]
status: active
confidence: verified
last_verified: 2026-12-06@721bf18
---
# How to make an agent step cancellable

## When
A run must stop on request (the local web UI starts and controls runs, T-0068 why). Any new step in
the harness loop that waits on the outside world needs this.

## Rules
- Pass the token in with a builder (`AgentLoop::with_cancel`). `new`, `start` and `resume` keep their
  signatures; a run without a token behaves as before (test: tests/agent.rs, unchanged).
- Check `is_cancelled()` before each boundary: before each model call, before each tool dispatch,
  and at the top of each loop iteration. Keep the explicit check before `tokio::select!`, because
  `select!` builds every branch future before it polls any of them (inferred, from the T-0068 report).
- Race only futures that are safe to drop: `provider.send`, a rate-limit sleep, an approval wait.
  A dropped send logs no `ModelResponded`. A dropped reservation stays counted (SpendLedger, I10),
  so the drop never under-counts money in the ledger.
- Never race `tool.execute`. A tool may be half-applied when dropped. It finishes, its
  `ToolFinished` is logged, and the next check ends the run (test: tests/cancel.rs::cancel_between_tool_calls_leaves_rest_unstarted).
- Cancel is `biased` first in the select, so a ready cancel wins over a ready result.
- End the run by appending `RunEnded{Cancelled}` and returning `Ok(RunOutcome)`, not `Err`.
  A cancel is a user decision, not a failure.
- An approval that never answers is cancelled by logging a denial, never by running the tool
  (test: tests/cancel.rs::cancel_during_approval_denies_without_running).

## Testing
- Use a fake whose `send` never resolves, cancel it from a spawned task, and bound the run with a
  `tokio::time::timeout` (test: tests/cancel.rs::cancel_aborts_inflight_model_call).
- `CancelToken::cancelled()` returns at once when already set, so a cancel before the first poll
  is not lost (test: tests/cancel.rs::cancelled_returns_at_once_when_already_set).

## Gaps
- A model call aborted by cancel is not logged, so a later resume cannot charge it (aos-harness
  module card, Open).
