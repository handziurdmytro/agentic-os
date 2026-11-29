//! # aos-store
//!
//! Single responsibility: the append-only event log — the source of truth from which every
//! context window, status view and resume is projected (kb/decisions/ADR-0002). SQLite now,
//! Postgres later, both behind [`EventLog`].
//!
//! Invariants: appends are atomic per batch; `seq` is gap-free per session; events are never
//! updated or deleted.
#![forbid(unsafe_code)]

use aos_core::{BoxFuture, Event, SessionId};

/// Errors of aos-store.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The operation is not implemented yet (M0 stub).
    #[error("not implemented yet: {0}")]
    Unimplemented(&'static str),
}

/// Result alias for aos-store.
pub type Result<T> = std::result::Result<T, Error>;

/// Append-only, per-session event log.
pub trait EventLog: Send + Sync {
    /// Appends `events` atomically. Fails if the first event's `seq` is not the session's next
    /// sequence number (optimistic concurrency: two writers cannot both append at one `seq`).
    fn append(&self, events: Vec<Event>) -> BoxFuture<'_, Result<()>>;
    /// Reads events of `session` with `seq >= from`, in order.
    fn read<'a>(&'a self, session: &'a SessionId, from: u64) -> BoxFuture<'a, Result<Vec<Event>>>;
    /// The next free sequence number of `session` (0 for an empty session).
    fn next_seq<'a>(&'a self, session: &'a SessionId) -> BoxFuture<'a, Result<u64>>;
}
