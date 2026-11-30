---
id: aos-core
type: module
title: aos-core
summary: Shared domain vocabulary: ids, TaskNode/TaskGraph, Budget/Spend/MicroUsd, Capability, Event, Tier/Effort/ModelChoice/Rung, BoxFuture. No I/O.
tags: [module, core]
related: [adr-0002-event-log-source-of-truth, adr-0007-boxfuture-trait-seams, adr-0013-event-vocabulary-tool-call-protocol, forward-compatible-serde, serde-unit-unknown-variant-rewrites-value, invariants]
sources: [crates/aos-core/src/lib.rs, crates/aos-core/Cargo.toml, crates/aos-core/src/event.rs::EventKind, crates/aos-core/src/event.rs::RunEndReason, tasks/T-0037.json]
status: active
confidence: verified
last_verified: 2026-11-30@9fb2622
---
# aos-core

Seam: none (types only); `BoxFuture` is the async return type of every seam — `crates/aos-core/src/lib.rs`.

## Depends on
- serde, serde_json, thiserror — the only external deps allowed (I6)

## Invariants
- Ids are non-empty, also when deserialized (check: src/ids.rs::tests::empty_id_is_rejected_on_construct_and_deserialize)
- Complexity is always 1..=5, also when deserialized (check: src/task.rs::tests::complexity_bounds)
- Unknown EventKind deserializes to Unknown (check: src/event.rs::tests::unknown_event_kind_deserializes)
- M2 event kinds round-trip and their `type` tags are snake_case (check: src/event.rs::tests::m2_kinds_round_trip, src/event.rs::tests::m2_kind_tags_are_snake_case)
- Unknown RunEndReason deserializes to Unknown; it re-serializes as "unknown", so logs are never rewritten (check: src/event.rs::tests::run_end_reason_unknown_deserializes)
- Session config (`SessionStarted`: model, effort, tools, max_output_tokens) is a log fact, not a type guarantee; refusing a changed resume is the harness's job (inferred from doc comments; ADR-0013 item 6)
- ModelResponded.message is raw JSON, not a typed ChatMessage: aos-core cannot depend on aos-model (I6); the harness owns the typed projection (verified: src/event.rs::EventKind)
- TaskGraph::ready returns nodes whose deps are all done (check: src/task.rs::tests::ready_respects_deps)
- Money is integer micro-USD; Budget::allows checks only max_cost in M0 (check: untested beyond types)

## Status
M0: real types with unit tests; fields will grow as M1–M4 need them.
M2: seven session/turn/tool/run-end EventKind variants and RunEndReason added (T-0037), not yet written by any writer.
Open: `Exec` doc in src/capability.rs:13 has `argv[0]` unbackticked, so rustdoc parses `[0]` as an intra-doc link (`unresolved link to 0`); cargo doc is not in the gate (see gotcha rustdoc-private-links-ungated). Verified by reading the source line; found by T-0037.
Open: the doc comment on `EventKind::ToolApproval` (src/event.rs) says approval precedes `ToolStarted`. The harness and ADR-0013 put `ToolStarted` first. Owner decision pending; see ADR-0013 Open items (found by T-0046 review, 2026-11-30).

## Decisions (cheap to reverse)
- 2026-11-29: ids validate via `serde(try_from = "String")`, so invalid ids never deserialize.
- 2026-11-29: `Event.at_unix_ms` is supplied by the writer; aos-core reads no clock.
