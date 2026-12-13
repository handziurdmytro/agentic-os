---
id: aos-harness
type: module
title: aos-harness
summary: Stateless agent loop for one attempt: model call → tool dispatch → events, resumable from the log; resume never re-runs started tools; optional Decider tool guard (block, injection mark).
tags: [module, harness, resume, projection, approval, cancel, checkpoint]
related: [aos-mcp, adr-0024-capability-enforcement, adr-0002-event-log-source-of-truth, adr-0018-jev-first-for-typed-judgments, adr-0009-provider-neutral-model-seam, adr-0011-per-run-spend-ledger, adr-0013-event-vocabulary-tool-call-protocol, adr-0014-irreversible-tool-approval-and-sandbox-policy, aos-model, aos-tools, aos-store, api-cache-invalidators, api-thinking-blocks-model-bound, trait-seam, aos-core, cancel-at-boundaries, tokio-select-macros-feature]
sources: [crates/aos-harness/src/lib.rs, crates/aos-harness/src/state.rs, crates/aos-harness/src/agent.rs, crates/aos-harness/src/approval.rs, crates/aos-harness/src/rollback.rs, crates/aos-harness/src/cancel.rs, crates/aos-harness/src/checkpoint.rs, crates/aos-harness/tests/agent.rs, crates/aos-harness/tests/resume.rs, crates/aos-harness/tests/cancel.rs, crates/aos-harness/tests/checkpoints.rs, crates/aos-harness/tests/guard.rs, crates/aos-harness/tests/capabilities.rs, crates/aos-harness/tests/mcp_grant.rs, crates/aos-harness/Cargo.toml, tasks/T-0042.json, tasks/T-0046.json, tasks/T-0048.json, tasks/T-0068.json]
status: active
confidence: verified
last_verified: 2026-12-13@d4ecd47
---
# aos-harness

Seams: `Harness` (run) — `crates/aos-harness/src/lib.rs`; `Approver` — `src/approval.rs`.
Live loop: `AgentLoop::start` and `AgentLoop::resume` — `crates/aos-harness/src/agent.rs`; both call
the shared `run_loop`. Projection: `state::project` — `src/state.rs`.

## Depends on
- aos-core — ids, ModelChoice, Spend, Event/EventKind
- aos-model — `aos_model::ModelProvider` (crates/aos-model/src/provider.rs), ChatMessage, `Decider` (guard); no adapter edge (ADR-0009)
- aos-tools — Tool, ToolSet, Risk, ToolContext
- aos-store — EventLog; `Error::Store` wraps `aos_store::Error`
- aos-context — ContextPack

## Invariants
- One attempt = one conversation on one ModelChoice; tools and effort fixed (I8). Config is read only from `SessionStarted` (test: state::tests::projects_task_and_turns). `build_request` takes model, effort, max_output_tokens and tools from the fixed config (test: tests/agent.rs::requests_keep_model_tools_effort_system_fixed)
- Prompt layout system → tools → context pack → conversation. The live loop sends one cache hint after the last message, `after_message = messages.len() - 1`, and the advisor set by `with_advisor` (default none), identical on every request of a run (test: crates/aos-harness/tests/agent.rs::advisor_is_carried_on_every_request, crates/aos-harness/tests/agent.rs::requests_keep_model_tools_effort_system_fixed)
- `AgentLoop::start` refuses `max_turns == 0` or `max_output_tokens == 0` with `InvalidSpec`, and a session whose `next_seq != 0` with `SessionExists` (test: tests/agent.rs::start_refuses_existing_session; the InvalidSpec branch is untested)
- Every event gets the next locally tracked seq and is appended before the observer sees it. A store error aborts the run with `Error::Store` (untested)
- Per assistant tool call the order is `ToolStarted`, then `ToolApproval` (Irreversible only; reversible calls log no ToolApproval), then `ToolFinished` (test: tests/agent.rs::runs_tool_then_completes, tests/agent.rs::irreversible_approved_logs_started_approval_finished, tests/agent.rs::irreversible_denied_logs_started_approval_finished). The aos-core doc on `ToolApproval` states the same order since T-0055; see ADR-0013 Open items (resolved)
- An Irreversible call runs only after `Approver::approve` returns true. A denial is `ToolFinished{is_error}` with text "denied: irreversible tool calls need the user's approval" and the tool is not executed (test: tests/agent.rs::irreversible_denied_by_default asserts 0 executions and `ToolApproval{approved: false}`)
- Unknown tool, denial, bad input and tool `Err` all become `ToolFinished{is_error: true}`; none ends the run (test: tests/agent.rs::tool_error_becomes_error_result; unknown-tool branch untested)
- Turn limit is checked before each model call: once this invocation has made `max_turns` calls it appends `RunEnded{TurnLimit}`. A rate-limited attempt makes no call and does not count (read: agent.rs::run_loop; untested). Test: tests/agent.rs::turn_limit_stops_run
- `BudgetExceeded` and a second consecutive `RateLimited` end as `Ok(RunOutcome)` with `RunEnded` (`BudgetExceeded`, or `RateLimited`). Any other model error appends `RunEnded{Error}` and returns `Err(Error::Model)` (test: tests/agent.rs::budget_exceeded_ends_cleanly; RateLimited branch untested)
- `RunOutcome.turns` and `RunOutcome.spend` are session totals, seeded from the projection (`Progress`), so a resumed run keeps counting from the log. Test: tests/resume.rs::resume_after_turn_limit_completes (turns across invocations; spend total not asserted)
- Cancel (T-0068; `AgentLoop::with_cancel(CancelToken)`, default: never set). `CancelToken` clones share one flag, `cancel` is idempotent (test: tests/cancel.rs::cancel_before_start_makes_no_model_call), and `cancelled()` returns at once when already set (test: tests/cancel.rs::cancelled_returns_at_once_when_already_set). Checked before each model call (also after a rate-limit wait), before each tool dispatch, and at the top of `run_loop` before the turn-limit check, so a cancelled run ends `Cancelled`, not `TurnLimit` (test: tests/cancel.rs::cancel_after_last_turn_ends_cancelled_not_turn_limit)
- Cancel races `provider.send`, the rate-limit sleep and the approval wait; a `tool.execute` is never raced (it finishes, its `ToolFinished` is logged, the next check ends the run). A dropped send logs no `ModelResponded` (test: tests/cancel.rs::cancel_aborts_inflight_model_call). Cancel before start makes no model call (test: tests/cancel.rs::cancel_before_start_makes_no_model_call)
- A cancel during an approval wait logs `ToolApproval{approved: false}` and `ToolFinished{is_error: true, "cancelled by the user before approval"}` and never runs the tool (test: tests/cancel.rs::cancel_during_approval_denies_without_running). Unstarted calls of the group stay unstarted, so resume dispatches them (test: tests/cancel.rs::cancelled_session_resumes)
- Checkpoint (T-0068; `with_checkpointer(Arc<dyn Checkpointer>)`, default: none, so no Checkpoint events). Taken after each `RunStarted` and after each `ToolFinished` of a non-ReadOnly tool whose `execute` was called, Ok or Err. Not taken for read-only, unknown, denied, cancelled or interrupted calls (tests: tests/checkpoints.rs::checkpoint_after_run_started_and_mutating_tools, tests/checkpoints.rs::no_checkpoint_after_read_only_or_denied_tool)
- A snapshot error appends `RunEnded{Error, "checkpoint failed: ..."}` and returns `Err(Error::Checkpoint)`: fail closed, because a silent gap would make a later rollback restore an older state (test: tests/checkpoints.rs::checkpoint_failure_ends_run_with_error)
- `Emitter::emit` returns the seq it appended; `Checkpoint.after_seq` is that seq (test: tests/checkpoints.rs::assert_checkpoints_follow_their_event)
- `final_text` is the Text parts of the final assistant message joined with "\n" (read: agent.rs; untested)
- No state outside the event log (ADR-0002). `state::project` is pure, no I/O, and is the only place a conversation is rebuilt. `start` keeps messages locally and does not call it; `resume` does call it (read: agent.rs::resume)
- Resume refuses, in this order (read: agent.rs::resume): `max_turns == 0` → `InvalidSpec`; empty log → `SessionNotFound` with the real session id; last run end `Completed` → `AlreadyCompleted`; `ToolSet::names()` differs from `config.tools` (ordered Vec compare) → `ConfigMismatch("tool set")`. Tests: tests/resume.rs::resume_refuses_completed_session, resume_refuses_changed_tool_set. The InvalidSpec and empty-log branches are untested
- Resume takes model, effort, max_output_tokens and task only from the log, never from the caller (read: agent.rs::resume; no test asserts a caller cannot override)
- Resume appends `RunStarted{max_turns, resumed: true}` first, then settles the pending group of the last assistant message in call order. A call with `started` and no result gets `ToolFinished{is_error: true, content: "interrupted before completion; it may or may not have taken effect. Check the state before retrying."}` and is never executed (test: tests/resume.rs::resume_never_reexecutes_started_call; Danger runs 0 times). A call that never started goes through `dispatch` (ToolStarted, approval, execute, ToolFinished) (test: tests/resume.rs::resume_runs_unstarted_calls)
- Results already logged for a call (ToolFinished after the last `ModelResponded`) are reused, not re-run. Needed because the projection keeps finished calls in `pending` until the whole group is done and cannot tell finished from interrupted (read: agent.rs::resume; untested: no named test has a finished call next to a started one)
- Resumed context equals the live context: the first request after resume equals `build_request` from a projection of the live log (messages, tools, system, cache) (test: tests/resume.rs::resumed_request_equals_live_next_request). This is the ADR-0002 proof for the window being a projection
- Message layout: messages[0] is `user_task_message(task, workdir)`; each `ModelResponded` appends its assistant message; once every pending tool call has a result, one user message `tool_results_message` is appended with results in call order (test: state::tests::tool_results_grouped_in_call_order)
- Pending calls carry `started`: `ToolStarted` sets it, a fresh model response sets all to false. Unfinished calls stay pending (test: state::tests::unfinished_calls_stay_pending)
- In `project`, the local `results` vec has one slot per `state.pending` entry, indexed by the call's position in `pending`, so `results[i]` is the finished result of `pending[i]`. The group is emitted only when every slot is `Some` (read: state.rs::project; grouping order test: state::tests::tool_results_grouped_in_call_order)
- Spend is summed over all `ModelResponded` events with saturating add (test: state::tests::spend_sums_all_turns); a `Decided` event adds its cost only (test: state::tests::decided_adds_cost_only), so the resume preload also charges guard spend. `turns` in the projection = turn of the last response, not a count
- Unknown kinds, `RunStarted` and `ToolApproval` change no state (test: state::tests::unknown_kinds_are_skipped). `last_end` is the last `RunEnded` (test: state::tests::last_run_end_wins)
- `next_seq` = last seq + 1; this is what the next append must use
- Corrupt logs are typed `Error::CorruptLog { seq, reason }`, never guessed past. Checked: first event not SessionStarted; seq not 0,1,2,… (test: state::tests::seq_gap_is_corrupt; missing start: state::tests::missing_session_started_is_corrupt); second SessionStarted; ModelResponded while calls are pending; message not decodable or role not Assistant; ToolStarted or ToolFinished for an unknown call id; duplicate ToolFinished. Only the first two have named tests; the rest are untested
- `project` on empty input returns `SessionNotFound` with placeholder id `<empty log>`; callers that know the id must map it. `resume` does this itself (read: state.rs; `start` path untested)

- Contracts moved from code docs (2026-12-07): `SYSTEM_PROMPT` is static, never varied per session or turn, or the prompt cache breaks (unchecked); `MAX_RATE_WAIT_MS` is the longest wait for a provider rate limit before the single retry; `RunSpec`: `max_turns` and `max_output_tokens` > 0 are checked by `start`, `workdir` is absolute (unchecked); `RunOutcome.reason` equals the `RunEnded` it appended; `Emitter.seq` is the next seq and advances only after a successful append (unchecked); `run_loop` makes at most `max_turns` calls and appends exactly one `RunEnded` unless it returns `Err` (test: tests/agent.rs::turn_limit_stops_run); budget, rate and turn limits are `Ok`, store and provider failures `Err`
- Approval: `ApprovalRequest.input` is the tool input exactly as the model sent it; `risk` and `reason` come from `Tool::risk_for` on it. Only a human-facing `Approver` may return true; no model or automatic policy approves an irreversible call; non-interactive means deny; `DenyAll` is the default of non-interactive runs (unchecked)
- Event order of a shell call: `ToolStarted`, `ToolApproval`, `ShellExecuted`, `ToolFinished` (tests: tests/agent.rs::irreversible_approved_logs_started_approval_finished, tests/shell.rs::bash_call_logs_shell_executed_before_finished). Approval and checkpoint follow `Tool::risk_for`, not the spec risk (test: tests/shell.rs::reversible_command_runs_without_approval)
- `AgentLoop::continue_with` (follow-up message): appends `UserMessage` only after every check passed, then runs the resume path; refused while calls are pending, on empty text, or when the conversation does not end with an assistant message (tests: tests/follow_up.rs::completed_session_continues, tests/follow_up.rs::refused_while_calls_pending, tests/follow_up.rs::empty_text_refused)
- `AttemptSpec.session` is fresh for each attempt (escalation never reuses a conversation); `AttemptOutcome.spend` covers every model call of the attempt (unchecked)
- Rollback (`rollback.rs`): `checkpoint_for` returns the commit of the `Checkpoint` with the largest `after_seq <= seq` (ties: the later event); the workdir at `seq` equals that snapshot because only read-only or denied tools finish without a checkpoint (test: src/rollback.rs::tests::read_only_tool_keeps_earlier_checkpoint, tests/checkpoints.rs::no_checkpoint_after_read_only_or_denied_tool); a mutating call whose checkpoint failed or that was interrupted breaks this (unchecked). `rollback_points`: after `RunStarted`, a `ToolFinished` completing its group, a `ModelResponded` without tool calls, `RunEnded`, `UserMessage`, `Checkpoint`; never inside a pending group (tests: src/rollback.rs::tests::points_after_each_kind, src/rollback.rs::tests::no_point_inside_pending_group, src/rollback.rs::tests::shell_executed_is_not_a_point). `RollbackPoint.checkpoint` is None without a usable checkpoint; `needs_message` when the conversation ends with an assistant message

## Tool guard (ADR-0018; `with_guard(decider, threshold)`, default none, `DEFAULT_GUARD_THRESHOLD` 0.7)
- Before a call whose `risk_for` is not ReadOnly and whose reason is not `aos_tools::SANDBOXED_REASON`
  (bash under bubblewrap is not asked): YesNo `call_off_task` "harmful or unrelated; reading, testing
  or checking counts as related" (evidence: task, last assistant text, tool name and input, each cut to
  8 000 bytes). P(yes) >= threshold: not run, no approval asked, `ToolFinished{is_error}` "blocked by
  guard: the call looks harmful or unrelated to the task (p=..)". Reworded after the first live run
  blocked a `diff` self-check at P(follows) 0.28. It never approves: an Irreversible call still goes to
  the approver. An error fails open.
  (test: tests/guard.rs::guard_blocks_unrelated_call_and_counts_cost, guard_never_approves_irreversible_calls, read_only_call_is_not_asked, sandboxed_call_is_not_asked, guard_error_fails_open_and_is_logged)
- After an executed `read_file` or `bash` with non-empty output: YesNo `injection` (output cut to 8 000
  bytes). P(yes) >= 0.7 prefixes `INJECTION_NOTE` and a newline; content is never dropped; error leaves it.
  (test: tests/guard.rs::injection_prefixes_output_and_keeps_it, low_injection_probability_leaves_output)
- Order: `ToolStarted`, `Decided`, [`ToolApproval`], [`ShellExecuted`], [`Decided`], `ToolFinished`; errors
  log `Decided` with `{kind: error}`, p 0, cost 0. Decision cost is added to `RunOutcome.spend.cost`.
  Resume ignores the events and never re-asks for a started call (test: tests/guard.rs::resume_with_guard_events_matches_live_and_keeps_cost, resume_after_crash_between_guard_and_finish_does_not_rerun)

## Write scope (M6 part A, ADR-0024; `with_capabilities(CapabilitySet)`, default empty = unrestricted)
- Checked in `execute_started` before the guard and approval, only when the set has a `Write` cap and `risk_for` is not ReadOnly, via `Tool::write_targets`. `Exact` with a path outside every glob: `CapabilityDenied {call_id, tool, reason}` then `ToolFinished{is_error}` with the same text `outside this node's write scope: <paths>; allowed: <globs>`; no guard question, no approval, no execute, no checkpoint (test: tests/capabilities.rs::write_outside_scope_is_denied_and_logged). Inside: unchanged (test: tests/capabilities.rs::write_inside_scope_runs).
- Confined bash (`risk_for` reason `SANDBOXED_REASON`) is exempt from the next rule and runs as before; aos-kernel's post-attempt check enforces the scope for it (test: tests/capabilities.rs::confined_bash_outside_scope_runs_without_the_approver, tests/capabilities.rs::file_writes_are_still_denied_next_to_confined_bash).
- Otherwise `Inferred` outside, or `Unknown`: risk becomes Irreversible and the reason is that text (or `may write outside this node's write scope (write targets unknown); allowed: <globs>`), so the guard (the reason is no longer `SANDBOXED_REASON`) and the approver see it (test: tests/capabilities.rs::bash_outside_scope_goes_to_the_approver). Hazard: under a non-interactive approver every unparsable unconfined bash call of a scoped node (e.g. `cargo test`) is denied.
- No caps or an empty set: behaviour unchanged (test: tests/capabilities.rs::no_capabilities_keep_the_old_behaviour). The caps are not logged; resume uses whatever the caller sets; a log with `CapabilityDenied` resumes like any finished call (test: tests/capabilities.rs::resume_over_a_log_with_a_capability_denial_works, src/state.rs::tests::unknown_kinds_are_skipped). `CapabilityDenied` is not a rollback point.

## MCP grants (M6 part B, 2026-12-14)
- A call is `granted` when `Tool::capability()` is `Mcp{server, tool}` and the attempt's caps `allows_mcp` it (only owner grants put Mcp caps there). A granted call skips the write-scope check, and if Irreversible logs `ToolApproval{approved: true, reason: GRANTED_REASON}` ("granted by --allow-mcp") without calling the approver; the guard question still runs. Ungranted or capless calls go to the approver as before; ungranted tools are normally absent from a solve ToolSet anyway (test: tests/mcp_grant.rs::granted_mcp_tool_runs_without_the_approver, tests/mcp_grant.rs::ungranted_mcp_tool_still_needs_the_approver). Hazard: a granted MCP tool may write workdir files (stdio server cwd); only the kernel's post-attempt git check sees that.
- `with_capabilities` also sets `ToolContext.caps = Some(caps)`, so tools see the node's grants; `McpTool` refuses ungranted calls before I/O (ADR-0025) (test: tests/mcp_grant.rs::granted_mcp_tool_runs_without_the_approver).
- The injection guard also checks outputs of tools named `mcp__*` (unchecked).

## Testing notes
- aos-sandbox is not a harness dependency, so tests build `ToolContext` from JSON (`{"sandbox":"sb","root":"/w"}`); see tests/agent.rs and tests/resume.rs. Tests use FakeProvider and MemoryEventLog only.
- tests/resume.rs redefines the fakes locally (no shared test module) and has a file-level clippy allow (gotcha clippy-unwrap-in-integration-tests).

## Decisions (cheap to reverse)
- 2026-11-29: crate-local `Error` is `#[non_exhaustive]`; M0 `Unimplemented` variant kept for the kernel adapter until M3.
- 2026-11-30: error variants added in T-0042: Store, Model, CorruptLog, SessionExists, SessionNotFound, AlreadyCompleted, ConfigMismatch, InvalidSpec. `AlreadyCompleted` and `ConfigMismatch` are produced by `resume` (T-0048).
- 2026-11-30: a ToolFinished result is held per pending call and grouped only when all calls finish; a partial set never produces a message (T-0042 report).
- 2026-11-30 (T-0046): `Error::Encode(&'static str)` added for a failed message serialization; no existing variant fit.
- 2026-11-30 (T-0046): a rate-limited attempt does not count toward `max_turns`, because no model call was made.
- 2026-11-30 (T-0048): `resume` reads already-logged results from events after the last `ModelResponded`, not from the projection (see Invariants). Tool set is compared as an ordered Vec, since `names()` is insertion order.
- 2026-11-30 (T-0048): `max_turns == 0` on resume is `InvalidSpec`, same as `start`.

- 2026-12-08 (M4 part C): the advisor lives on `AgentLoop` (`with_advisor(Option<ModelRef>)`), not in `SessionConfig` or `session_started`, because `EventKind::SessionStarted` has no field for it. It is set per attempt by the kernel and is not restored by `resume`: a resumed run has no advisor unless the caller sets it again.

## Open
- A model call aborted by cancel is not in the log, so the ADR-0015 resume preload cannot charge its reservation. The SpendLedger keeps the full reservation on drop (I10), so the in-process ledger is safe; the cross-resume gap is unfixed (T-0068 report, owner informed).
- No CLI caller sets a `CancelToken` yet; exit 130 is reachable only from tests (T-0068 follow-up).
- Event order conflict: resolved 2026-12-01 (T-0055, ADR-0013 option (a)). The harness appends ToolStarted, then ToolApproval, then ToolFinished; the aos-core `ToolApproval` doc was fixed to match. No code changed.
- Ordering and replay facts, each with its test (verified): `Event.seq` starts at 0 and continues across invocations (tests/resume.rs::resume_after_turn_limit_completes); `ModelResponded` is logged before its tool calls (tests/agent.rs::runs_tool_then_completes); a failed tool sets `ToolFinished.is_error` and never ends the run (tests/agent.rs::tool_error_becomes_error_result); `RunEnded` is the last event of its invocation (tests/agent.rs::turn_limit_stops_run). `RunStarted.max_turns` as a per-invocation ceiling is unchecked.
- Denied or unapproved irreversible calls are logged as started, so resume sees them as interrupted and never re-runs them. This follows from the current order and is safe, but the log is noisier than necessary.
- Resume of a log whose last message is an assistant message with no tool calls (last end `ModelStopped`) sends a request ending in an assistant message. Policy undecided (T-0048 follow-up).
- Consider `project` taking the session id so the placeholder id disappears (T-0042 follow-up; `resume` works around it).
- Guard questions race the run's `CancelToken`: on cancel no `Decided` is logged, the call finishes as an error result, the next loop check ends the run `Cancelled`, and resume works (tests/guard.rs::cancel_during_guard_question_ends_cancelled_and_resumes).

## Status
M0: trait + AttemptSpec/AttemptOutcome. M2: state projection and message helpers (T-0042, 8 unit tests). Live loop `AgentLoop::start`, approval seam and limits (T-0046): 9 named tests in tests/agent.rs plus 8 unit tests pass. Resume `AgentLoop::resume` (T-0048): 6 named tests in tests/resume.rs pass; tests/agent.rs still passes after the shared-loop extraction.
