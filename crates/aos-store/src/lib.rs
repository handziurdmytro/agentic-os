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
    pub started_at_unix_ms: i64,
}

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("seq conflict in session {session}: expected {expected}, got {got}")]
    SeqConflict {
        session: SessionId,
        expected: u64,
        got: u64,
    },
    #[error("invalid batch: {0}")]
    InvalidBatch(&'static str),
    #[error("corrupt event at session {session}, seq {seq}")]
    Corrupt { session: SessionId, seq: u64 },
    #[error("backend error: {0}")]
    Backend(String),
    #[error("unsupported schema version {found}")]
    UnsupportedSchema { found: i64 },
}

pub type Result<T> = std::result::Result<T, Error>;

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

pub trait EventLog: Send + Sync {
    fn append(&self, events: Vec<Event>) -> BoxFuture<'_, Result<()>>;
    fn read<'a>(&'a self, session: &'a SessionId, from: u64) -> BoxFuture<'a, Result<Vec<Event>>>;
    fn next_seq<'a>(&'a self, session: &'a SessionId) -> BoxFuture<'a, Result<u64>>;
}
