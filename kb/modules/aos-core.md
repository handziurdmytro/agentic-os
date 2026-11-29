---
id: aos-core
type: module
title: aos-core
summary: Shared domain vocabulary: ids, TaskNode/TaskGraph, Budget/Spend/MicroUsd, Capability, Event, Tier/Effort/ModelChoice/Rung, BoxFuture. No I/O.
tags: [module, core]
related: [adr-0002-event-log-source-of-truth, adr-0007-boxfuture-trait-seams, invariants]
sources: [crates/aos-core/src/lib.rs, crates/aos-core/Cargo.toml]
status: active
confidence: verified
last_verified: 2026-11-29@0000000
---
# aos-core

Seam: none (types only); `BoxFuture` is the async return type of every seam — `crates/aos-core/src/lib.rs`.

## Depends on
- serde, serde_json, thiserror — the only external deps allowed (I6)

## Invariants
- Ids are non-empty, also when deserialized (check: src/ids.rs::tests::empty_id_is_rejected_on_construct_and_deserialize)
- Complexity is always 1..=5, also when deserialized (check: src/task.rs::tests::complexity_bounds)
- Unknown EventKind deserializes to Unknown (check: src/event.rs::tests::unknown_event_kind_deserializes)
- TaskGraph::ready returns nodes whose deps are all done (check: src/task.rs::tests::ready_respects_deps)
- Money is integer micro-USD; Budget::allows checks only max_cost in M0 (check: untested beyond types)

## Status
M0: real types with unit tests; fields will grow as M1–M4 need them.

## Decisions (cheap to reverse)
- 2026-11-29: ids validate via `serde(try_from = "String")`, so invalid ids never deserialize.
- 2026-11-29: `Event.at_unix_ms` is supplied by the writer; aos-core reads no clock.
