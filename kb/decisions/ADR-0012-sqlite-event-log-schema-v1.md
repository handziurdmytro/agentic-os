---
id: adr-0012-sqlite-event-log-schema-v1
type: adr
title: SQLite event log schema v1 via sqlx without macros
summary: M2 event log is one STRICT SQLite events table keyed (session, seq) via sqlx runtime queries; the full Event JSON is the source of truth; WAL, synchronous FULL; DB outside the workdir.
tags: [decision, event-log, sqlite, sqlx, aos-store, durability]
related: [adr-0002-event-log-source-of-truth, adr-0013-event-vocabulary-tool-call-protocol, adr-0011-per-run-spend-ledger, aos-store, invariants]
sources: [tasks/T-0036.json, tasks/T-0038.json, tasks/T-0039.json, tasks/T-0050.json, crates/aos-store/src/lib.rs, crates/aos-core/src/event.rs, docs/ARCHITECTURE.md, CLAUDE.md]
status: draft
confidence: inferred
last_verified: 2026-11-30@b7d29b7
decision: proposed
---
# ADR-0012: SQLite event log schema v1 via sqlx without macros

Date: 2026-11-30 · Decision: proposed (owner not yet asked) · Deciders: aos-librarian drafting from cards T-0036, T-0038, T-0039, T-0050

## Context
ADR-0002 makes the append-only event log the source of truth; resume, status and context are
projections of it. M2 needs a durable local backend before any kernel exists. ADR-0002 names SQLite
now and Postgres later behind the same `EventLog` seam (`crates/aos-store/src/lib.rs`). The card
set fixes the concrete shape; this ADR records it so later schema changes start from a known state.

## Decision
1. Driver: `sqlx` with `default-features = false` and features `runtime-tokio` and `sqlite` only.
   No `macros`, no `migrate`, no TLS (T-0036). All queries use the runtime query API (T-0039).
2. One table: `events(session TEXT, seq INTEGER, at_unix_ms INTEGER, kind TEXT, event TEXT)` with
   `PRIMARY KEY (session, seq)`, declared `STRICT` (T-0039).
3. `kind` is the event's serde `type` tag, kept only for queries. `event` holds the whole
   `aos_core::Event` as JSON and is the only column decoded on read. The JSON is the source of truth.
4. Schema version is `PRAGMA user_version`. At 0, `open` creates the table and sets 1 in one
   `BEGIN IMMEDIATE` transaction (the version is read inside it, so two openers cannot both migrate).
   At 1 it does nothing. Above 1 it returns `Error::UnsupportedSchema { found }` and
   never writes, so an older binary cannot corrupt a newer log.
5. `append` runs in one `BEGIN IMMEDIATE` transaction (write lock taken before the read, so concurrent
   writers wait on busy_timeout): next seq = `COALESCE(MAX(seq) + 1, 0)` for the session, then
   `check_batch` (all-or-nothing), inserts, commit. Code: `crates/aos-store/src/sqlite.rs::SqliteEventLog`. A primary-key violation from a concurrent writer
   maps to `SeqConflict`, never `Backend`.
6. No statement updates or deletes event rows. Rows that fail to decode are `Corrupt { session, seq }`
   and carry no serde text (gotcha serde-error-text-quotes-values).
7. Durability: `journal_mode = WAL`, `synchronous = FULL`, `busy_timeout` 5 s (T-0039).
8. Location: `$XDG_STATE_HOME/aos/events.db`, else `$HOME/.local/state/aos/events.db` (T-0050).
   The CLI refuses a db whose canonical parent is inside the workdir (`AppError::DbInsideWorkdir`),
   so a sandboxed bash call cannot reach the log.

## Consequences
- A crash mid-append leaves either all or none of a batch (transaction), so `seq` stays gap-free (I7).
- Unknown event kinds survive: a row with a future `type` reads as `EventKind::Unknown` and its
  payload is unchanged (test `future_kind_row_reads_as_unknown`, T-0039).
- Changing the table shape requires schema v2 and a migration path. Do not add columns to v1 in place.
- `synchronous = FULL` costs an fsync per commit; latency is accepted for crash safety.
- Tests that need the store use a tempdir file, not `:memory:`, so the reopen and contention
  behaviour is exercised (T-0039 tests).

## Alternatives considered
- Postgres now: an extra server to run for a single local tool; deferred to M7 behind the same seam.
- One JSON file per session: no atomic multi-event append and no seq uniqueness enforced by the
  engine. Rejected (inferred: the cards give no reason; this follows from the transaction rules).
- sqlx compile-time macros: they need a database or an offline cache at build time. Rejected by the
  M2 cards, which require runtime queries only (inferred reason: keeps the build offline).
- Storing typed columns per event field: schema churn on every event kind. Rejected; the JSON
  payload keeps unknown fields and kinds (ADR-0002, I3).

## Revisit when
- A second process writes the same log concurrently in volume beyond what WAL with one writer
  handles (M7 distributed mode moves the log to Postgres).
- A schema change is needed: write schema v2 with an explicit migration, never an in-place edit.
