---
id: aos-core
type: module
title: aos-core
summary: Shared domain vocabulary: ids, TaskNode/TaskGraph, Budget/Spend/MicroUsd, Capability, Event, Tier/Effort/ModelChoice/Rung, BoxFuture. No I/O.
tags: [module, core]
related: [adr-0022-context-packs, adr-0002-event-log-source-of-truth, adr-0004-routing-ladder, adr-0007-boxfuture-trait-seams, adr-0013-event-vocabulary-tool-call-protocol, adr-0016-comments-for-agents, forward-compatible-serde, serde-unit-unknown-variant-rewrites-value, invariants]
sources: [crates/aos-core/src/lib.rs, crates/aos-core/src/routing.rs, crates/aos-core/Cargo.toml, crates/aos-core/src/event.rs::EventKind, crates/aos-core/src/event.rs::RunEndReason, crates/aos-core/src/capability.rs::Capability, tasks/T-0037.json, tasks/T-0055.json]
status: active
confidence: verified
last_verified: 2026-12-09@030c17d
---
# aos-core

Seam: none (types only); `BoxFuture` is the async return type of every seam — `crates/aos-core/src/lib.rs`.

## Depends on
- serde, serde_json, thiserror — the only external deps allowed (I6)

## Invariants
- Ids are non-empty, also when deserialized (test: src/ids.rs::tests::empty_id_is_rejected_on_construct_and_deserialize; the test names NodeId, all four ids share one macro)
- Complexity is always 1..=5, also when deserialized (test: src/task.rs::tests::complexity_bounds)
- Unknown EventKind deserializes to Unknown (test: src/event.rs::tests::unknown_event_kind_deserializes)
- M2 event kinds round-trip and their `type` tags are snake_case (test: src/event.rs::tests::m2_kinds_round_trip, src/event.rs::tests::m2_kind_tags_are_snake_case)
- `Checkpoint{after_seq, commit}` and `Forked{parent, at_seq, checkpoint?, undo?}` are additive kinds; the optional Forked fields default to None when absent (test: src/event.rs::tests::forked_without_optional_fields_deserializes). Both are in the tag test (test: src/event.rs::tests::m2_kind_tags_are_snake_case). The harness writes Checkpoint only when a checkpointer is set; the projection ignores both kinds through its `_ => {}` arm (read: crates/aos-harness/src/state.rs::project; no test covers the new kinds)
- `RunEndReason::Cancelled` serializes as "cancelled" and round-trips (test: src/event.rs::tests::cancelled_reason_round_trips); the CLI maps it to exit 130 (test: crates/aos-cli/src/app.rs::tests::exit_codes_map_reasons)
- Unknown RunEndReason deserializes to Unknown; it re-serializes as "unknown", so logs are never rewritten (test: src/event.rs::tests::run_end_reason_unknown_deserializes)
- Session config (`SessionStarted`: model, effort, tools, max_output_tokens) is a log fact, not a type guarantee. Resume takes model, effort and max_output_tokens from the log and refuses only a changed tool set (test: crates/aos-harness/tests/resume.rs::resume_refuses_changed_tool_set, crates/aos-harness/tests/resume.rs::resumed_request_equals_live_next_request; ADR-0013 item 6)
- Irreversible tool calls are logged `ToolStarted -> ToolApproval -> ToolFinished`; reversible calls log no ToolApproval; only `approved: true` runs the tool (test: crates/aos-harness/tests/resume.rs::resume_runs_unstarted_calls, crates/aos-harness/tests/agent.rs::irreversible_denied_by_default, crates/aos-harness/tests/agent.rs::irreversible_runs_when_approved, crates/aos-harness/tests/agent.rs::irreversible_approved_logs_started_approval_finished, crates/aos-harness/tests/agent.rs::irreversible_denied_logs_started_approval_finished). That ToolApproval is appended before the tool has any effect is unchecked
- `ModelResponded.spend` is the spend of one response, not a running total (test: crates/aos-harness/tests/agent.rs::per_turn_spend_logged); the harness sums it (test: crates/aos-harness/src/state.rs::tests::spend_sums_all_turns)
- `RunStarted.max_turns` is the ceiling of one invocation, not of the session (unchecked)
- Log contract: `seq` is 0,1,2,... across invocations and appended events are never edited (test: crates/aos-harness/tests/resume.rs::resume_after_turn_limit_completes). `SessionStarted` is written once; `RunStarted.resumed` is false only for the first run; `ModelResponded.turn` is 1-based across the session; `call_id` is unique per session; exactly one `ToolFinished` per `call_id`; a failed tool sets `is_error` and never ends the run (test: crates/aos-harness/tests/agent.rs::tool_error_becomes_error_result); `RunEnded` is the last event of its invocation, at most one per invocation, its `detail` never holds secrets (test: crates/aos-harness/tests/agent.rs::turn_limit_stops_run); `Forked` follows the copied prefix up to `at_seq` (unchecked)
- Field notes (unchecked): `SessionStarted.workdir` is absolute and `tools` are in the order sent to the model; `effort` None means no effort setting; `NodeRouted.choice` None is a no-LLM rung; `Verified.reason` is carried into the next attempt; `ToolStarted.input` is exactly as the model sent it; `ToolFinished.content` is the text the model receives; `Checkpoint.commit` is a hex git object id; `Event.at_unix_ms` is ms since the Unix epoch. `RunEndReason`: Completed = end-of-turn stop, TurnLimit = the invocation's `max_turns`, BudgetExceeded = the ledger refused the next call, RateLimited = resumable, ModelStopped = a stop the harness does not continue from (e.g. refusal), Error = `detail` says why, Cancelled = user cancel, resumable (test: crates/aos-harness/tests/cancel.rs::cancelled_session_resumes)
- `ModelResponded.cost_known` false means the provider reported `Cost::Unknown` and `spend.cost` is not a price (test: crates/aos-harness/tests/agent.rs::per_turn_spend_logged); `stop` is the snake_case `aos_model::StopReason`
- `UserMessage` is valid only when no tool call is pending and the conversation ends with an assistant message (test: crates/aos-harness/src/state.rs::tests::user_message_needs_assistant_last)
- `ShellExecuted{call_id, record}` is one per shell tool run, appended right before its `ToolFinished` with the same `call_id`; the projection ignores it (test: crates/aos-harness/tests/shell.rs::bash_call_logs_shell_executed_before_finished). `ShellRecord`: missing fields other than `command` default (test: src/event.rs::tests::shell_record_defaults_missing_fields); `cwd` is relative to the sandbox root; `exit_code` is None on timeout or signal; output is capped by the sandbox with a `[truncated N bytes]` marker; `duration_ms` is wall clock around the sandbox exec; `risk` is the snake_case risk the call was classified with (unchecked)
- `Decided{question, backend, value, probability, cost}`: `value` is the raw JSON of `aos_model::DecisionValue` (aos-core cannot depend on aos-model); written by aos-kernel (test: src/event.rs::tests::m2_kinds_round_trip)
- `Planned{nodes: [PlannedNode{id, title}], cost, replan, accepted}` and `AttemptRecorded{session, model, effort, passed, cost, reason}` are additive kinds written by aos-kernel so a `SolveOutcome` can be rebuilt from the request session; `reason` defaults to empty when absent (test: src/event.rs::tests::m2_kinds_round_trip, src/event.rs::tests::attempt_recorded_without_reason_deserializes)
- `AttemptRecorded` also carries `kind`, `planned_complexity`, `complexity` (after the Jev raise; 0 = unknown), `advisor` (`ModelChoice.advisor`) and `interrupted` (cancel or budget stop, says nothing about the model); all default when absent, so old logs parse; the node is `Event.node` (test: src/event.rs::tests::attempt_recorded_without_reason_deserializes, src/event.rs::tests::m2_kinds_round_trip)
- `routing.rs`: `RoutingObservation{kind, complexity, tier, effort, advisor, passed, cost}` is one attempt; `aggregate` folds observations into `BucketStats{kind, complexity, rung: RungKey, n, passed, cost_sum}` ordered by (kind, complexity, rung); kind "" and complexity 0 (old logs) form their own bucket; an advisor makes a separate rung (test: src/routing.rs::tests::aggregate_groups_by_kind_complexity_and_rung, src/routing.rs::tests::advisor_makes_its_own_rung, src/routing.rs::tests::aggregate_is_ordered_and_empty_is_empty). `tier_from_model_id` maps a model id by substring (test: src/routing.rs::tests::model_ids_map_to_tiers); observations deserialize with defaults (test: src/routing.rs::tests::observation_round_trips_and_defaults)
- ModelResponded.message is raw JSON, not a typed ChatMessage: aos-core cannot depend on aos-model (I6); the harness owns the typed projection (verified: src/event.rs::EventKind)
- TaskGraph::ready returns nodes whose deps are all done (test: src/task.rs::tests::ready_respects_deps)
- Money is integer micro-USD; Budget::allows checks only max_cost in M0 (unchecked beyond types)
- Budget.max_context_tokens applies to each model call (unchecked); a Budget field of None inherits from the parent, never unlimited (unchecked)
- Capabilities only grant; absence denies. They are not enforced before M6 (inferred from the Capability doc; unchecked)
- Capability Read/Write take repo-relative globs; Exec names argv[0] only, not a shell command; Mcp calls go through the credential proxy (unchecked, doc contracts)

## Status
M0: real types with unit tests; fields will grow as M1–M4 need them.
M2: seven session/turn/tool/run-end EventKind variants and RunEndReason added (T-0037); written by the harness (aos-harness).
Resolved 2026-12-01 (T-0055): the `ToolApproval` doc in src/event.rs said approval precedes `ToolStarted`. It now states the code and harness order, option (a) of ADR-0013 Open items. The doc had contradicted the code since T-0046.
Resolved 2026-12-01 (T-0055): `argv[0]` in the `Exec` doc of src/capability.rs is backticked, so `cargo doc -p aos-core --no-deps` is warning-free. The gate runs cargo doc with `-D warnings` since T-0065.

## Decisions (cheap to reverse)
- 2026-11-29: ids validate via `serde(try_from = "String")`, so invalid ids never deserialize.
- 2026-11-29: `Event.at_unix_ms` is supplied by the writer; aos-core reads no clock.
- 2026-12-01: doc comments in crates/aos-core are for agents only (ADR-0016). Module orientation lives here, not in `//!`.
- 2026-12-08: routing telemetry types live in aos-core so aos-router can use them without the store (M4 part A).
- 2026-12-09 (M4 part B): `NodeRouted` gains `source` (policy|stats|pooled|explore, empty for old logs), `expected_cost` and `observations`, all `#[serde(default)]`. (test: crates/aos-core/src/event.rs::tests::node_routed_without_reason_deserializes)
- 2026-12-09 (ADR-0021): `EventKind::FollowUpReceived {text}` starts a new round of a request session; `RequestReceived.workdir` (`#[serde(default)]`, empty in old logs) is the request's workdir. (test: crates/aos-core/src/event.rs::tests::follow_up_and_request_without_workdir_deserialize, crates/aos-core/src/event.rs::tests::m2_kinds_round_trip)
- 2026-12-13 (M5 part C, ADR-0022): `EventKind::ContextAssembled {items: [ContextItemRef {source, tokens}], tokens, budget, error}`, every field `#[serde(default)]`, logged by aos-kernel on the node before each attempt. (test: crates/aos-core/src/event.rs::tests::context_assembled_with_missing_fields_deserializes, crates/aos-core/src/event.rs::tests::m2_kinds_round_trip)
- 2026-12-09 (M4 part D): `EventKind::AttemptRecorded.budget` (`MicroUsd`, `#[serde(default)]`, 0 for old logs) is the attempt's spend cap. (test: crates/aos-core/src/event.rs::tests::attempt_recorded_without_reason_deserializes)
- 2026-12-13 (M5 part D): `EventKind::LessonsRecorded {written, updated, dropped, cost, error}`, every field `#[serde(default)]`, logged by aos-kernel in the request session before `run_ended` when the librarian ran; `cost` counts toward the request. (test: crates/aos-core/src/event.rs::tests::lessons_recorded_with_missing_fields_deserializes, crates/aos-core/src/event.rs::tests::m2_kinds_round_trip)
