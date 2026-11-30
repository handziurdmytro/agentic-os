//! # aos-store
//!
//! Single responsibility: the append-only event log — the source of truth from which every
//! context window, status view and resume is projected (kb/decisions/ADR-0002). SQLite now,
//! Postgres later, both behind [`EventLog`].
//!
//! Invariants: appends are atomic per batch; `seq` is gap-free per session; events are never
//! updated or deleted.
#![forbid(unsafe_code)]

mod memory;
mod sqlite;

pub use memory::MemoryEventLog;
pub use sqlite::SqliteEventLog;

use aos_core::{BoxFuture, Event, EventKind, SessionId};

/// Errors of aos-store.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The batch's first `seq` is not the session's next `seq`; nothing was stored.
    #[error("seq conflict in session {session}: expected {expected}, got {got}")]
    SeqConflict {
        session: SessionId,
        expected: u64,
        got: u64,
    },
    /// The batch breaks a log rule (mixed sessions, gaps, `Unknown` kind); nothing was stored.
    #[error("invalid batch: {0}")]
    InvalidBatch(&'static str),
    /// A stored event could not be decoded at `session` / `seq`.
    #[error("corrupt event at session {session}, seq {seq}")]
    Corrupt { session: SessionId, seq: u64 },
    /// The storage backend failed; the message is backend-specific and carries no event payload.
    #[error("backend error: {0}")]
    Backend(String),
    /// The database file has a schema version this build does not know; nothing was changed.
    #[error("unsupported schema version {found}")]
    UnsupportedSchema { found: i64 },
}

/// Result alias for aos-store.
pub type Result<T> = std::result::Result<T, Error>;

/// Validates `events` against a session whose next free seq is `next`. Shared by every backend
/// so that all of them accept and reject the same batches. An empty batch is valid.
pub(crate) fn check_batch(events: &[Event], next: u64) -> Result<()> {
    let Some(first) = events.first() else {
        return Ok(());
    };
    if events.iter().any(|ev| ev.session != first.session) {
        return Err(Error::InvalidBatch(
            "all events of a batch must share one session",
        ));
    }
    if events
        .iter()
        .any(|ev| matches!(ev.kind, EventKind::Unknown))
    {
        return Err(Error::InvalidBatch(
            "unknown event kinds cannot be appended: their payload would be lost",
        ));
    }
    if first.seq != next {
        return Err(Error::SeqConflict {
            session: first.session.clone(),
            expected: next,
            got: first.seq,
        });
    }
    let contiguous = events
        .windows(2)
        .all(|pair| pair[0].seq.checked_add(1) == Some(pair[1].seq));
    if !contiguous {
        return Err(Error::InvalidBatch("seqs must increase by exactly 1"));
    }
    Ok(())
}

/// Append-only, per-session event log.
pub trait EventLog: Send + Sync {
    /// Appends `events` as one all-or-nothing batch. The first event's `seq` must equal the
    /// session's next seq (else [`Error::SeqConflict`]), so two writers cannot both append at one
    /// `seq`. Seqs must increase by exactly 1 and all events must share one session (else
    /// [`Error::InvalidBatch`]). On any error nothing is stored. An empty batch is a no-op.
    fn append(&self, events: Vec<Event>) -> BoxFuture<'_, Result<()>>;
    /// Reads events of `session` with `seq >= from`, in increasing seq order. An unknown session
    /// yields an empty list.
    fn read<'a>(&'a self, session: &'a SessionId, from: u64) -> BoxFuture<'a, Result<Vec<Event>>>;
    /// The next free sequence number of `session`. Contract: 0 for a session with no events.
    fn next_seq<'a>(&'a self, session: &'a SessionId) -> BoxFuture<'a, Result<u64>>;
}
