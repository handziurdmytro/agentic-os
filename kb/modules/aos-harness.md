---
id: aos-harness
type: module
title: aos-harness
summary: Stateless agent loop for one attempt: model call → tool dispatch → events, resumable from the log. AgentLoop::start (T-0046) runs fresh sessions; resume is T-0048.
tags: [module, harness, resume, projection, approval]
related: [adr-0002-event-log-source-of-truth, adr-0009-provider-neutral-model-seam, adr-0011-per-run-spend-ledger, adr-0013-event-vocabulary-tool-call-protocol, adr-0014-irreversible-tool-approval-and-sandbox-policy, aos-model, aos-tools, aos-store, api-cache-invalidators, api-thinking-blocks-model-bound, trait-seam]
sources: [crates/aos-harness/src/lib.rs, crates/aos-harness/src/state.rs, crates/aos-harness/src/agent.rs, crates/aos-harness/src/approval.rs, crates/aos-harness/tests/agent.rs, crates/aos-harness/Cargo.toml, tasks/T-0042.json, tasks/T-0046.json]
status: active
confidence: verified
last_verified: 2026-11-30@9c6f413
---
# aos-harness

Seams: `Harness` (run) — `crates/aos-harness/src/lib.rs`; `Approver` — `src/approval.rs`.
Live loop: `AgentLoop::start` — `crates/aos-harness/src/agent.rs`. Projection: `state::project` — `src/state.rs`.

## Depends on
- aos-core — ids, ModelChoice, Spend, Event/EventKind
- aos-model — `aos_model::ModelProvider` (crates/aos-model/src/provider.rs), ChatMessage; no adapter edge (ADR-0009)
- aos-tools — Tool, ToolSet, Risk, ToolContext
- aos-store — EventLog; `Error::Store` wraps `aos_store::Error`
- aos-context — ContextPack

## Invariants
- One attempt = one conversation on one ModelChoice; tools and effort fixed (I8). Config is read only from `SessionStarted` (test: state::tests::projects_task_and_turns). `build_request` takes model, effort, max_output_tokens and tools from the fixed config (test: tests/agent.rs::requests_keep_model_tools_effort_system_fixed)
- Prompt layout system → tools → context pack → conversation. The live loop sends one cache hint after the last message, `after_message = messages.len() - 1`, and no advisor (test: requests_keep_model_tools_effort_system_fixed)
- `AgentLoop::start` refuses `max_turns == 0` or `max_output_tokens == 0` with `InvalidSpec`, and a session whose `next_seq != 0` with `SessionExists` (test: tests/agent.rs::start_refuses_existing_session; the InvalidSpec branch is untested)
- Every event gets the next locally tracked seq and is appended before the observer sees it. A store error aborts the run with `Error::Store` (untested)
- Per assistant tool call the order is `ToolStarted`, then `ToolApproval` (Irreversible only), then `ToolFinished` (test: tests/agent.rs::runs_tool_then_completes checks the exact kind order). This conflicts with the aos-core doc on `ToolApproval`; see Open
- An Irreversible call runs only after `Approver::approve` returns true. A denial is `ToolFinished{is_error}` with text "denied: irreversible tool calls need the user's approval" and the tool is not executed (test: tests/agent.rs::irreversible_denied_by_default asserts 0 executions and `ToolApproval{approved: false}`)
- Unknown tool, denial, bad input and tool `Err` all become `ToolFinished{is_error: true}`; none ends the run (test: tests/agent.rs::tool_error_becomes_error_result; unknown-tool branch untested)
- Turn limit is checked before each model call: once this invocation has made `max_turns` calls it appends `RunEnded{TurnLimit}`. A rate-limited attempt makes no call and does not count (read: agent.rs::run_loop; untested). Test: tests/agent.rs::turn_limit_stops_run
- `BudgetExceeded` and a second consecutive `RateLimited` end as `Ok(RunOutcome)` with `RunEnded` (`BudgetExceeded`, or `RateLimited`). Any other model error appends `RunEnded{Error}` and returns `Err(Error::Model)` (test: tests/agent.rs::budget_exceeded_ends_cleanly; RateLimited branch untested)
- `RunOutcome.turns` and `RunOutcome.spend` are session totals, seeded from `Progress` so resume can continue counting (read: agent.rs; resume untested)
- `final_text` is the Text parts of the final assistant message joined with "\n" (read: agent.rs; untested)
- No state outside the event log (ADR-0002). `state::project` is pure, no I/O, and is the only place a conversation is rebuilt. `start` keeps messages locally and does not call it; T-0048 resume must use `project` and the shared `pub(crate) run_loop` (read: agent.rs; sharing is untested)
- Message layout: messages[0] is `user_task_message(task, workdir)`; each `ModelResponded` appends its assistant message; once every pending tool call has a result, one user message `tool_results_message` is appended with results in call order (test: state::tests::tool_results_grouped_in_call_order)
- Pending calls carry `started`: `ToolStarted` sets it, a fresh model response sets all to false. Unfinished calls stay pending (test: state::tests::unfinished_calls_stay_pending)
- Spend is summed over all `ModelResponded` events with saturating add (test: state::tests::spend_sums_all_turns). `turns` in the projection = turn of the last response, not a count
- Unknown kinds, `RunStarted` and `ToolApproval` change no state (test: state::tests::unknown_kinds_are_skipped). `last_end` is the last `RunEnded` (test: state::tests::last_run_end_wins)
- `next_seq` = last seq + 1; this is what the next append must use
- Corrupt logs are typed `Error::CorruptLog { seq, reason }`, never guessed past. Checked: first event not SessionStarted; seq not 0,1,2,… (test: state::tests::seq_gap_is_corrupt; missing start: state::tests::missing_session_started_is_corrupt); second SessionStarted; ModelResponded while calls are pending; message not decodable or role not Assistant; ToolStarted or ToolFinished for an unknown call id; duplicate ToolFinished. Only the first two have named tests; the rest are untested
- Empty input is `SessionNotFound` with placeholder id `<empty log>`, because `project` receives no session id (untested; the caller that knows the id should map it)

## Testing notes
- aos-sandbox is not a harness dependency, so tests build `ToolContext` from JSON (`{"sandbox":"sb","root":"/w"}`); see tests/agent.rs. Tests use FakeProvider and MemoryEventLog only.

## Decisions (cheap to reverse)
- 2026-11-29: crate-local `Error` is `#[non_exhaustive]`; M0 `Unimplemented` variant kept for the kernel adapter until M3.
- 2026-11-30: error variants added in T-0042: Store, Model, CorruptLog, SessionExists, SessionNotFound, AlreadyCompleted, ConfigMismatch, InvalidSpec. `ConfigMismatch` and `AlreadyCompleted` have no producer yet (T-0048).
- 2026-11-30: a ToolFinished result is held per pending call and grouped only when all calls finish; a partial set never produces a message (T-0042 report).
- 2026-11-30 (T-0046): `Error::Encode(&'static str)` added for a failed message serialization; no existing variant fit.
- 2026-11-30 (T-0046): a rate-limited attempt does not count toward `max_turns`, because no model call was made.

## Open
- `SessionNotFound` carries a placeholder id on empty input; consider `project` taking the session id (T-0042 follow-up).
- Event order conflict (owner decision): the harness appends ToolStarted before ToolApproval, as ADR-0013 item 3 and the T-0046 card say. The aos-core doc on `EventKind::ToolApproval` says approval comes first and only approved calls get ToolStarted. The code matches ADR-0013; the doc is the outlier. Details and options in ADR-0013 Open items. Code is not changed by the librarian.
- Denied or unapproved irreversible calls are logged as started, so resume sees them as interrupted and never re-runs them. This follows from the current order and is safe, but the log is noisier than necessary.

## Status
M0: trait + AttemptSpec/AttemptOutcome. M2: state projection and message helpers (T-0042, 8 unit tests). Live loop `AgentLoop::start`, approval seam and limits (T-0046): 9 named tests in tests/agent.rs plus 8 unit tests pass. Resume (T-0048) not yet written.
