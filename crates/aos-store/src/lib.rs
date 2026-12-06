#![forbid(unsafe_code)]

mod memory;
mod sqlite;

pub use memory::MemoryEventLog;
pub use sqlite::SqliteEventLog;

use aos_core::{BoxFuture, Event, EventKind, SessionId};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionInfo {
    pub session: SessionId,
    pub last_seq: u64,
    /// `at_unix_ms` of seq 0; 0 when seq 0 is missing.
    pub started_at_unix_ms: i64,
}

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The batch's first `seq` is not the session's next `seq`; nothing is stored
    /// (test: tests/sqlite.rs::concurrent_writers_one_wins).
    #[error("seq conflict in session {session}: expected {expected}, got {got}")]
    SeqConflict {
        session: SessionId,
        expected: u64,
        got: u64,
    },
    /// The batch breaks a log rule (mixed sessions, gaps, `Unknown` kind); nothing is stored
    /// (test: src/memory.rs::tests::non_contiguous_batch_rejected_atomically, src/memory.rs::tests::mixed_session_batch_rejected, src/memory.rs::tests::unknown_kind_rejected).
    #[error("invalid batch: {0}")]
    InvalidBatch(&'static str),
    /// A stored event could not be decoded at `session` / `seq`
    /// (test: tests/sqlite.rs::corrupt_row_is_typed_error).
    #[error("corrupt event at session {session}, seq {seq}")]
    Corrupt { session: SessionId, seq: u64 },
    /// The storage backend failed; the message is backend-specific and carries no event payload
    /// (unchecked).
    #[error("backend error: {0}")]
    Backend(String),
    /// The open is refused for a schema version this build does not know
    /// (test: tests/sqlite.rs::newer_schema_refused). Nothing is written (unchecked).
    #[error("unsupported schema version {found}")]
    UnsupportedSchema { found: i64 },
}

pub type Result<T> = std::result::Result<T, Error>;

/// Validates `events` against a session whose next free seq is `next`. Every backend calls it, so
/// all of them accept and reject the same batches. An empty batch is valid (unchecked).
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

/// Append-only, per-session event log. Events are never updated or deleted (unchecked).
pub trait EventLog: Send + Sync {
    /// Appends `events` as one all-or-nothing batch. The first `seq` must equal the session's next
    /// seq, so two writers cannot both append at one seq
    /// (test: tests/sqlite.rs::concurrent_writers_one_wins).
    /// Seqs increase by exactly 1 and share one session, else `InvalidBatch`; nothing is stored on
    /// error (test: src/memory.rs::tests::non_contiguous_batch_rejected_atomically, src/memory.rs::tests::mixed_session_batch_rejected, src/memory.rs::tests::unknown_kind_rejected). An empty batch
    /// is a no-op (unchecked).
    fn append(&self, events: Vec<Event>) -> BoxFuture<'_, Result<()>>;
    /// Events of `session` with `seq >= from`, in increasing seq order
    /// (test: src/memory.rs::tests::read_from_offset). An unknown session yields an empty list
    /// (test: src/memory.rs::tests::next_seq_of_empty_session_is_zero).
    fn read<'a>(&'a self, session: &'a SessionId, from: u64) -> BoxFuture<'a, Result<Vec<Event>>>;
    /// The next free seq of `session`; 0 for a session with no events
    /// (test: src/memory.rs::tests::next_seq_of_empty_session_is_zero).
    fn next_seq<'a>(&'a self, session: &'a SessionId) -> BoxFuture<'a, Result<u64>>;
}
