---
id: adr-0002-event-log-source-of-truth
type: adr
title: Event log as the source of truth
summary: Every state change is an append-only event; context windows, status and resume are projections. Harnesses are stateless, sandboxes disposable, wake(session) resumes anywhere.
tags: [decision, event-log, state, resume]
related: [adr-0001-modular-monolith, invariants, aos-store, aos-core]
sources: [crates/aos-core/src/event.rs, crates/aos-store/src/lib.rs, docs/ARCHITECTURE.md]
status: active
confidence: verified
last_verified: 2026-11-29@0000000
decision: accepted
---
# ADR-0002: Event log as the source of truth

Date: 2026-11-29 · Decision: accepted · Deciders: owner, founding engineer

## Context
Agent runs are long and fail midway (rate limits, crashes, dead sandboxes); they must be resumable
on any worker (M7). Cost accounting and router statistics need a complete, trustworthy history.

## Decision
- `aos_store::EventLog` is append-only per session; `seq` is gap-free; events are never updated or deleted.
- Every state change is appended before it takes effect (kernel invariant).
- A node attempt's context window is rebuilt from the log; a harness holds no state that is not in
  the log. `aos_kernel::Kernel::wake(session)` resumes from the last event.
- `aos_core::EventKind` deserializes unknown kinds to `Unknown`, so older readers survive newer logs
  (test: `crates/aos-core/src/event.rs::tests::unknown_event_kind_deserializes`).
- Sandboxes are disposable; a dead sandbox becomes a tool-error event, not a crash.
- `append` uses optimistic concurrency (expected next `seq`), so two workers cannot write one session.

## Consequences
- Telemetry (`kb/routing/log.jsonl` now, the store later) is derived, never primary.
- Log size grows with tool output; large payloads may later move to blob storage referenced by events.

## Alternatives considered
- Mutable state tables — no audit trail, hard resume.
- Transcript held in the harness — dies with the process.

## Revisit when
Log volume or read latency is measured to hurt (then snapshots, still derived from the log).
