---
id: aos-store
type: module
title: aos-store
summary: Append-only event log, the source of truth; SQLite, Postgres and memory backends. Seams: EventLog (append with expected seq, read from seq, next_seq) and EventIndex (session and routing queries).
tags: [module, store]
related: [adr-0002-event-log-source-of-truth, trait-seam, adr-0012-sqlite-event-log-schema-v1, adr-0028-postgres-event-log]
sources: [crates/aos-store/src/lib.rs, crates/aos-store/src/memory.rs, crates/aos-store/src/sqlite.rs, crates/aos-store/src/postgres.rs, crates/aos-store/tests/sqlite.rs, crates/aos-store/tests/conformance.rs, crates/aos-store/Cargo.toml, tasks/T-0038.json, tasks/T-0039.json]
status: active
confidence: verified
last_verified: 2026-12-08@a08b88f
---
# aos-store

Seam: `EventLog` — `crates/aos-store/src/lib.rs`. Its method docs are the contract (append is
all-or-nothing; read returns seq >= from in order; next_seq is 0 for an unknown session).

## Depends on
- aos-core — Event, EventKind, SessionId, BoxFuture
- sqlx (runtime-tokio, sqlite, postgres; no macros, no migrate) — used by `SqliteEventLog` and `PgEventLog` only

## Batch rules (one function for every backend)
`crates/aos-store/src/lib.rs::check_batch(events, next)` is the only place the append rules live.
Every backend must call it before writing. Rules, in check order (test: `memory::tests`):
1. Empty batch is Ok (append is a no-op).
2. All events share one session, else `InvalidBatch`.
3. Each event is checked for `EventKind::Unknown` first, else `InvalidBatch`. Reason: a reader that
   does not know a kind holds only the tag, so writing it back would destroy data a newer writer wrote.
4. First seq must equal `next`, else `SeqConflict { session, expected, got }`. This is the optimistic
   concurrency that keeps two writers from interleaving in one session (ADR-0002).
5. Seqs increase by exactly 1 (checked with `checked_add`, so `u64::MAX` cannot overflow), else `InvalidBatch`.

Rule 3 before rule 4 is a decision: a batch that is both wrong-seq and unknown reports the more
specific `InvalidBatch`. Test: `memory::tests::unknown_kind_rejected`.

## Errors
`Error` is `#[non_exhaustive]`: `SeqConflict`, `InvalidBatch(&'static str)`, `Corrupt { session, seq }`,
`Backend(String)`, `UnsupportedSchema { found: i64 }`. Verified: `crates/aos-store/src/lib.rs::Error`.
`Corrupt` is returned by `SqliteEventLog::read` for a row that fails to decode; `Backend` wraps driver
failures; `UnsupportedSchema` by `SqliteEventLog::open`. `MemoryEventLog` returns no `Backend` or `Corrupt`.

## MemoryEventLog
- `crates/aos-store/src/memory.rs::MemoryEventLog`: `Mutex<HashMap<SessionId, Vec<Event>>>`, `Default`,
  re-exported as `aos_store::MemoryEventLog`.
- Futures complete on the first poll (`Box::pin(async move {..})`, no await points), so tests need no
  runtime: they drive futures with a no-op-waker `block_on` (pattern in `aos-model/src/fake.rs::tests`).
- A poisoned lock is recovered with `PoisonError::into_inner`. Not yet tested (open, see T-0038 follow-ups).
- Insert happens only after `check_batch` passes, so a rejected batch leaves no empty session entry.
- A session's events are stored in seq order, gap-free from 0; a batch is fully stored or not at all (test: crates/aos-store/src/memory.rs::tests::non_contiguous_batch_rejected_atomically, crates/aos-store/src/memory.rs::tests::append_then_read_in_order). Moved from the code docs 2026-12-09.
- Always compiled, not behind a feature: the workspace gate would skip a feature-gated test
  (gotcha feature-gated-tests-skipped-by-workspace).
- Seven tests in `memory::tests`: append_then_read_in_order, wrong_first_seq_conflicts,
  non_contiguous_batch_rejected_atomically, mixed_session_batch_rejected, unknown_kind_rejected,
  next_seq_of_empty_session_is_zero, read_from_offset. A compile check `_assert_dyn` keeps the trait dyn-compatible.

## SqliteEventLog (schema v1, ADR-0012)
- `crates/aos-store/src/sqlite.rs::SqliteEventLog` wraps a `SqlitePool`. Verified: `open` sets WAL,
  synchronous FULL and busy_timeout 5 s, reads `PRAGMA user_version`, and at 0 creates the STRICT
  `events` table and sets 1 in one transaction. At 1 it does nothing.
- Open at user_version above 1 returns `UnsupportedSchema` and writes nothing. Test: `tests/sqlite.rs::newer_schema_refused`.
- Append and the migration run under `BEGIN IMMEDIATE` (`Pool::begin_with`). The write lock is taken before
  `MAX(seq)` is read, so a concurrent writer waits on busy_timeout. A unique violation on (session, seq)
  still maps to `SeqConflict` as a backstop. Test: `tests/sqlite.rs::concurrent_writers_one_wins`.
  Inferred: a deferred transaction would hit SQLITE_BUSY on the upgrade; the test checks only the outcome.
- Reads decode only the `event` column. A row that fails to decode is `Corrupt { session, seq }` with no
  serde text (gotcha serde-error-text-quotes-values). Test: `tests/sqlite.rs::corrupt_row_is_typed_error`.
- A row with an unknown `type` reads as `EventKind::Unknown` and its stored JSON is unchanged.
  Test: `tests/sqlite.rs::future_kind_row_reads_as_unknown`.
- Six tests in `tests/sqlite.rs` (file-level clippy allow, see clippy-unwrap-in-integration-tests):
  round_trip_survives_reopen, concurrent_writers_one_wins, wrong_first_seq_conflicts,
  future_kind_row_reads_as_unknown, newer_schema_refused, corrupt_row_is_typed_error.
- Queries are sqlx runtime API only. Verified: `rg -n 'query!|query_as!' crates/aos-store` is empty.

## Queries: trait `EventIndex` (docs moved from the code on 2026-12-08)
The four query methods are no longer inherent: `EventIndex` (dyn-compatible, BoxFuture) is implemented by `SqliteEventLog`, `PgEventLog` and `MemoryEventLog`. Callers must `use aos_store::EventIndex`. `EventStore` = `EventLog + EventIndex` (blanket impl), the type behind `open_event_log`.
- Rows are only inserted, never updated or deleted (unchecked). A second writer at the same seq gets `Error::SeqConflict` (test: tests/sqlite.rs::concurrent_writers_one_wins).
- Hazard: sqlx database errors carry SQLite's message only, never bound values (unchecked).
- `open` creates schema v1 on a version-0 file (test: tests/sqlite.rs::round_trip_survives_reopen) and refuses a newer schema with `UnsupportedSchema` (test: tests/sqlite.rs::newer_schema_refused).
- `sessions()`: every session with at least one event, ordered by session id (test: tests/sqlite.rs::sessions_lists_each_session_once).
- `request_sessions()`: sessions whose seq 0 has kind `request_received`, newest first by seq 0 time, ties by id; `SessionInfo.last_seq` is the session's last seq and `started_at_unix_ms` is `at_unix_ms` of seq 0 (0 when seq 0 is missing) (test: tests/sqlite.rs::request_sessions_lists_only_request_roots_newest_first).
- `routing_observations()`: one `RoutingObservation` per `attempt_recorded` row across sessions, ordered by session and seq. Skipped: `interrupted` attempts, legacy rows with reason `cancelled` or starting `the request spend cap` (cancel or budget stops), unknown model ids and attempts without effort. Failed agents and failed verifications count (test: tests/sqlite.rs::routing_observations_skip_interrupted_attempts)
- `routing_sessions()`: sessions holding at least one `attempt_recorded`, ordered by id (test: tests/sqlite.rs::routing_observations_skip_interrupted_attempts)

## PgEventLog (M7 part C, ADR-0028)
- `crates/aos-store/src/postgres.rs::PgEventLog`: sqlx `PgPool` (8 connections). `connect(url)` migrates; `connect_in(url, Some(schema))` pins `search_path` (tests use one fresh schema each).
- Schema v1: `aos_schema(version)` plus `events(session TEXT, seq BIGINT, at_unix_ms BIGINT, kind TEXT, event TEXT, PRIMARY KEY (session, seq))`; same semantics as SQLite v1, `event` holds the full Event JSON (source of truth). Migration runs in one transaction under `pg_advisory_xact_lock`, so concurrent starters are safe and a second run is a no-op (test: tests/conformance.rs::postgres_migration_is_idempotent_and_refuses_newer). A stored version above 1 gives `UnsupportedSchema` (same test).
- Append is one transaction: read `MAX(seq)+1`, `check_batch`, insert rows, commit. Seq contiguity and uniqueness are enforced by the primary key; the loser of a race gets `Error::SeqConflict` (the typed conflict; unique violation at insert or commit), never a reorder (test: tests/conformance.rs::postgres_concurrent_one_wins, postgres::t_conflict_on_duplicate).
- Unknown kinds: append rejects `EventKind::Unknown`; a stored row with a future kind reads as `Unknown` and its JSON is untouched (test: tests/conformance.rs::postgres_unknown_kind_row_reads_as_unknown).
- All `ORDER BY session` use `COLLATE "C"` so the order equals SQLite and memory byte order (test: tests/conformance.rs::postgres::t_sessions_order).
- Hazard: the connection URL may hold a password; connect errors replace the URL and the password with a placeholder and the URL is never logged (test: tests/conformance.rs::connect_error_never_contains_the_password).
- Postgres tests run only when `AOS_TEST_PG_URL` is set, else they print a skip line and return; each uses a fresh schema dropped at the end.

## Conformance suite
`tests/conformance.rs` runs one generic fn per behaviour against memory, SQLite and Postgres: t_append_read_next, t_gapless, t_conflict_on_duplicate, t_unknown_rejected, t_sessions_order, t_request_sessions, t_routing, t_large_and_unicode (2 MB payload, unicode), plus concurrent-writer tests per backend.

## `open_event_log(target)`
`crates/aos-store/src/lib.rs::open_event_log`: `postgres://` or `postgresql://` gives `PgEventLog`; `sqlite:<path>` or a bare path gives `SqliteEventLog`. Returns `Arc<dyn EventStore>` (test: tests/conformance.rs::open_event_log_picks_the_backend). For the `--db` flag of part D.

## Invariants
- Append is atomic per batch and rejects a wrong first seq (optimistic concurrency) (check: `memory::tests`, `tests/sqlite.rs::wrong_first_seq_conflicts`)
- A batch with an `EventKind::Unknown` event is never stored (check: `memory::tests::unknown_kind_rejected`)
- Events are never updated or deleted (I7) (check: no API; `rg -n -i '(UPDATE\s+events|DELETE\s+FROM)' crates/aos-store/src` is empty, T-0039 verify)
- A newer schema is never written by an older binary (check: `tests/sqlite.rs::newer_schema_refused`)

## Status
M7 part C: `PgEventLog`, `EventIndex`, `open_event_log` and the conformance suite are in place (ADR-0028, proposed). Since part D (2026-12-14) aos-cli holds `Arc<dyn EventStore>` from `app::open_log` (Postgres URL or SQLite path) and workers append `attempt_reported` to attempt sessions (ADR-0029).
M2 in progress. `MemoryEventLog` (T-0038) and `SqliteEventLog` (T-0039, schema v1) are in place; both call
`check_batch`. Event log location and the workdir refusal are the CLI's job (ADR-0012 item 8), not this crate's.
Open: `SqliteEventLog` has no `close`, so pool shutdown is not deterministic (T-0039 follow-up).

## Decisions (cheap to reverse)
- 2026-11-29: crate-local `Error` is `#[non_exhaustive]`; the M0 `Unimplemented` variant was replaced by real errors (T-0038).
- 2026-11-30: `MemoryEventLog` does not derive `Serialize`/`Deserialize`: it is a backend holding a `Mutex`, not a
  value that crosses a boundary (T-0038). The rule for crossing types still applies to the event types it stores.
- 2026-11-30: SQLite append and open's migration use `BEGIN IMMEDIATE`, not a deferred transaction, so concurrent
  writers serialize on busy_timeout and the migration cannot run twice (T-0039). The PK violation path stays as a fallback.
- 2026-12-08: cancel and budget stops are excluded from routing observations (M4 part A).
