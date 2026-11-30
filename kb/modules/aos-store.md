---
id: aos-store
type: module
title: aos-store
summary: Append-only event log, the source of truth; SQLite now, Postgres later. Seam: EventLog (append with expected seq, read from seq, next_seq).
tags: [module, store]
related: [adr-0002-event-log-source-of-truth, trait-seam, adr-0012-sqlite-event-log-schema-v1]
sources: [crates/aos-store/src/lib.rs, crates/aos-store/src/memory.rs, crates/aos-store/Cargo.toml, tasks/T-0038.json]
status: active
confidence: verified
last_verified: 2026-11-30@2cae0cc
---
# aos-store

Seam: `EventLog` — `crates/aos-store/src/lib.rs`. Its method docs are the contract (append is
all-or-nothing; read returns seq >= from in order; next_seq is 0 for an unknown session).

## Depends on
- aos-core — Event, EventKind, SessionId, BoxFuture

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
`Backend(String)`. Verified: `crates/aos-store/src/lib.rs::Error`; the M0 `Unimplemented` variant is gone
(`rg -n Unimplemented crates/aos-store/src` is empty). Inferred: `Corrupt` is meant for a stored row that
fails to decode or breaks seq order, and `Backend` for driver failures; no backend returns them yet.

## MemoryEventLog
- `crates/aos-store/src/memory.rs::MemoryEventLog`: `Mutex<HashMap<SessionId, Vec<Event>>>`, `Default`,
  re-exported as `aos_store::MemoryEventLog`.
- Futures complete on the first poll (`Box::pin(async move {..})`, no await points), so tests need no
  runtime: they drive futures with a no-op-waker `block_on` (pattern in `aos-model/src/fake.rs::tests`).
- A poisoned lock is recovered with `PoisonError::into_inner`. Not yet tested (open, see T-0038 follow-ups).
- Insert happens only after `check_batch` passes, so a rejected batch leaves no empty session entry.
- Always compiled, not behind a feature: the workspace gate would skip a feature-gated test
  (gotcha feature-gated-tests-skipped-by-workspace).
- Seven tests in `memory::tests`: append_then_read_in_order, wrong_first_seq_conflicts,
  non_contiguous_batch_rejected_atomically, mixed_session_batch_rejected, unknown_kind_rejected,
  next_seq_of_empty_session_is_zero, read_from_offset. A compile check `_assert_dyn` keeps the trait dyn-compatible.

## Invariants
- Append is atomic per batch and rejects a wrong first seq (optimistic concurrency) (check: `memory::tests`; SQLite tests in T-0039)
- A batch with an `EventKind::Unknown` event is never stored (check: `memory::tests::unknown_kind_rejected`)
- Events are never updated or deleted (I7) (check: no API exists for it)

## Status
M2 in progress. `MemoryEventLog` is in place (T-0038); the SQLite backend (T-0039, ADR-0012 schema) is planned
and must reuse `check_batch`, mapping driver errors to `Backend` and bad rows to `Corrupt`.

## Decisions (cheap to reverse)
- 2026-11-29: crate-local `Error` is `#[non_exhaustive]`; the M0 `Unimplemented` variant was replaced by real errors (T-0038).
- 2026-11-30: `MemoryEventLog` does not derive `Serialize`/`Deserialize`: it is a backend holding a `Mutex`, not a
  value that crosses a boundary (T-0038). The rule for crossing types still applies to the event types it stores.
