#![forbid(unsafe_code)]

mod memory;
mod postgres;
mod sqlite;

pub use memory::MemoryEventLog;
pub use postgres::PgEventLog;
pub use sqlite::SqliteEventLog;

use std::path::Path;
use std::sync::Arc;

use aos_core::{BoxFuture, Event, EventKind, RoutingObservation, SessionId, tier_from_model_id};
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

pub trait EventIndex: Send + Sync {
    fn sessions(&self) -> BoxFuture<'_, Result<Vec<SessionInfo>>>;
    fn request_sessions(&self) -> BoxFuture<'_, Result<Vec<SessionInfo>>>;
    fn routing_observations(&self) -> BoxFuture<'_, Result<Vec<RoutingObservation>>>;
    fn routing_sessions(&self) -> BoxFuture<'_, Result<Vec<SessionId>>>;
}

pub trait EventStore: EventLog + EventIndex {}

impl<T: EventLog + EventIndex + ?Sized> EventStore for T {}

pub(crate) fn session_of(id: String) -> Result<SessionId> {
    SessionId::new(id).map_err(|_| Error::Backend("invalid session id in store".to_owned()))
}

pub(crate) fn session_info(id: String, last: i64, started: i64) -> Result<SessionInfo> {
    Ok(SessionInfo {
        session: session_of(id)?,
        last_seq: u64::try_from(last)
            .map_err(|_| Error::Backend("negative seq in store".to_owned()))?,
        started_at_unix_ms: started,
    })
}

pub(crate) fn corrupt_at(id: &str, seq: i64) -> Error {
    SessionId::new(id).map_or_else(
        |_| Error::Backend("invalid session id in store".to_owned()),
        |session| Error::Corrupt {
            session,
            seq: u64::try_from(seq).unwrap_or(0),
        },
    )
}

pub(crate) fn kind_tag(event: &Event) -> Result<String> {
    let value = serde_json::to_value(&event.kind)
        .map_err(|_| Error::Backend("event encode failed".to_owned()))?;
    value
        .get("type")
        .and_then(|t| t.as_str())
        .map(str::to_owned)
        .ok_or_else(|| Error::Backend("event has no type tag".to_owned()))
}

const LEGACY_BUDGET_STOP: &str = "the request spend cap";

pub(crate) fn observation_of(kind: &EventKind) -> Option<RoutingObservation> {
    let EventKind::AttemptRecorded {
        model,
        effort,
        passed,
        cost,
        reason,
        kind,
        complexity,
        advisor,
        interrupted,
        ..
    } = kind
    else {
        return None;
    };
    if *interrupted || reason == "cancelled" || reason.starts_with(LEGACY_BUDGET_STOP) {
        return None;
    }
    Some(RoutingObservation {
        kind: kind.clone(),
        complexity: *complexity,
        tier: tier_from_model_id(model)?,
        effort: (*effort)?,
        advisor: *advisor,
        passed: *passed,
        cost: *cost,
    })
}

pub async fn open_event_log(target: &str) -> Result<Arc<dyn EventStore>> {
    if target.starts_with("postgres://") || target.starts_with("postgresql://") {
        return Ok(Arc::new(PgEventLog::connect(target).await?));
    }
    let path = target.strip_prefix("sqlite:").unwrap_or(target);
    Ok(Arc::new(SqliteEventLog::open(Path::new(path)).await?))
}
