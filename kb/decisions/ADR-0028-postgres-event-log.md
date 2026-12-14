---
id: adr-0028-postgres-event-log
type: adr
title: Postgres event log next to SQLite via sqlx, conflict as the split-brain signal
summary: PgEventLog stores the same (session, seq) events table in Postgres through sqlx runtime queries; a primary key makes a lost append race a typed SeqConflict; queries moved to the EventIndex trait.
tags: [decision, event-log, postgres, sqlx, aos-store]
related: [adr-0002-event-log-source-of-truth, adr-0012-sqlite-event-log-schema-v1, adr-0007-boxfuture-trait-seams, aos-store]
sources: [crates/aos-store/src/postgres.rs, crates/aos-store/src/lib.rs, crates/aos-store/tests/conformance.rs, Cargo.toml]
status: draft
confidence: inferred
last_verified: 2026-12-14@dba429f
decision: proposed
---
# ADR-0028: Postgres event log

## Context
Several workers (M7) must share one event log. SQLite is single-host. ADR-0002 makes the log the source of truth and ADR-0012 fixed schema v1 for SQLite.

## Decision
1. Add `PgEventLog` in `aos-store` using sqlx with the `postgres` feature, the same crate already used for SQLite (one driver family, no macros, no `DATABASE_URL` at build). Rejected: `tokio-postgres` (second driver, second pool), an external queue (a new moving part for the same semantics).
2. Schema v1 mirrors SQLite: `events(session, seq, at_unix_ms, kind, event)` with `PRIMARY KEY (session, seq)`, `event` is the full JSON text and the source of truth. TEXT, not JSONB, so stored bytes round-trip exactly and unknown kinds survive.
3. Conflict semantics: append is one transaction; the primary key is the arbiter. The writer that loses a race on the same (session, seq) gets `Error::SeqConflict`, which workers treat as split-brain detection (another writer owns this session). The log never reorders or renumbers.
4. Migration: a `aos_schema(version)` table; startup runs under a transaction-scoped advisory lock, creates v1 when absent, is a no-op at v1 and refuses a newer version (`UnsupportedSchema`). Future versions add steps in the same transaction.
5. Queries (`sessions`, `request_sessions`, `routing_observations`, `routing_sessions`) move from inherent SQLite methods to the dyn-compatible `EventIndex` trait implemented by all backends. `open_event_log` picks a backend from a path, `sqlite:` or `postgres://`.
6. Ordering by session uses `COLLATE "C"` so all backends agree.
7. The connection URL is never logged and is redacted from errors.

## Consequences
CLI call sites need `use aos_store::EventIndex`. Postgres tests are opt-in via `AOS_TEST_PG_URL`. Isolation is READ COMMITTED; correctness rests on the primary key, not on isolation level. Pool size, TLS and retry policy are open and cheap to change.
