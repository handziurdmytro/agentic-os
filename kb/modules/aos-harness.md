---
id: aos-harness
type: module
title: aos-harness
summary: Stateless agent loop for one attempt: model call → tool dispatch → events, resumable from the log. Seam: Harness. state::project rebuilds the conversation from events.
tags: [module, harness, resume, projection]
related: [adr-0002-event-log-source-of-truth, adr-0009-provider-neutral-model-seam, adr-0013-event-vocabulary-tool-call-protocol, aos-model, aos-tools, aos-store, api-thinking-blocks-model-bound]
sources: [crates/aos-harness/src/lib.rs, crates/aos-harness/src/state.rs, crates/aos-harness/Cargo.toml, tasks/T-0042.json]
status: active
confidence: verified
last_verified: 2026-11-30@d39fb0d
---
# aos-harness

Seam: `Harness` (run) — `crates/aos-harness/src/lib.rs`. Projection: `state::project` — `crates/aos-harness/src/state.rs`.

## Depends on
- aos-core — ids, ModelChoice, Spend, Event/EventKind
- aos-model — `aos_model::ModelProvider` (crates/aos-model/src/provider.rs), ChatMessage; no adapter edge (ADR-0009)
- aos-tools — Tool
- aos-store — EventLog; `Error::Store` wraps `aos_store::Error`
- aos-context — ContextPack

## Invariants
- One attempt = one conversation on one ModelChoice; tools and effort fixed (I8). Config is read only from `SessionStarted` (test: state::tests::projects_task_and_turns)
- Prompt layout system → tools → context pack → conversation; breakpoints after tools and at the latest message (check: M2 tests on request bodies)
- No state outside the event log (ADR-0002). `state::project` is pure, no I/O, and is the only place a conversation is rebuilt; the live loop (T-0046) and resume (T-0048) must share it (verified in state.rs; sharing untested until T-0046/T-0048)
- Message layout: messages[0] is `user_task_message(task, workdir)`; each `ModelResponded` appends its assistant message; once every pending tool call has a result, one user message `tool_results_message` is appended with results in call order (test: state::tests::tool_results_grouped_in_call_order)
- Pending calls carry `started`: `ToolStarted` sets it, a fresh model response sets all to false. Unfinished calls stay pending (test: state::tests::unfinished_calls_stay_pending)
- Spend is summed over all `ModelResponded` events with saturating add (test: state::tests::spend_sums_all_turns). `turns` = turn of the last response, not a count
- Unknown kinds, `RunStarted` and `ToolApproval` change no state (test: state::tests::unknown_kinds_are_skipped). `last_end` is the last `RunEnded` (test: state::tests::last_run_end_wins)
- `next_seq` = last seq + 1; this is what the next append must use
- Corrupt logs are typed `Error::CorruptLog { seq, reason }`, never guessed past. Checked: first event not SessionStarted; seq not 0,1,2,… (test: state::tests::seq_gap_is_corrupt; missing start: state::tests::missing_session_started_is_corrupt); second SessionStarted; ModelResponded while calls are pending; message not decodable or role not Assistant; ToolStarted or ToolFinished for an unknown call id; duplicate ToolFinished. Only the first two have named tests; the rest are untested
- Empty input is `SessionNotFound` with placeholder id `<empty log>`, because `project` receives no session id (untested; the caller that knows the id should map it)

## Decisions (cheap to reverse)
- 2026-11-29: crate-local `Error` is `#[non_exhaustive]`; M0 `Unimplemented` variant kept for the kernel adapter until M3.
- 2026-11-30: error variants added in T-0042: Store, Model, CorruptLog, SessionExists, SessionNotFound, AlreadyCompleted, ConfigMismatch, InvalidSpec. `ConfigMismatch` and `AlreadyCompleted` have no producer yet (T-0046/T-0048).
- 2026-11-30: a ToolFinished result is held per pending call and grouped only when all calls finish; a partial set never produces a message (T-0042 report).

## Open
- `SessionNotFound` carries a placeholder id on empty input; consider `project` taking the session id (T-0042 follow-up).

## Status
M0: trait + AttemptSpec/AttemptOutcome. M2: state projection and message helpers done (T-0042, 8 unit tests). Live loop (T-0046) and resume (T-0048) not yet written.
