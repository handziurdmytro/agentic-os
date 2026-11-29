---
id: aos-store
type: module
title: aos-store
summary: Append-only event log, the source of truth; SQLite now, Postgres later. Seam: EventLog (append with expected seq, read from seq, next_seq).
tags: [module, store]
related: [adr-0002-event-log-source-of-truth]
sources: [crates/aos-store/src/lib.rs, crates/aos-store/Cargo.toml]
status: active
confidence: verified
last_verified: 2026-11-29@0000000
---
# aos-store

Seam: `EventLog` — `crates/aos-store/src/lib.rs`.

## Depends on
- aos-core — Event, SessionId, BoxFuture

## Invariants
- Append is atomic per batch and rejects a wrong first seq (optimistic concurrency) (check: M2 tests)
- Events are never updated or deleted (I7) (check: no API exists for it)

## Status
M0: trait only. M2: SQLite (sqlx) implementation.

## Decisions (cheap to reverse)
- 2026-11-29: crate-local `Error` is `#[non_exhaustive]` with an M0 `Unimplemented` variant; replace it as real errors appear.
