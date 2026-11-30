use std::path::Path;
use std::time::Duration;

use aos_core::{BoxFuture, Event, SessionId};
use sqlx::Row;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqliteSynchronous};

use crate::{Error, EventLog, Result, check_batch};

/// The schema version this build writes and understands.
const SCHEMA_VERSION: i64 = 1;

/// SQLite-backed [`EventLog`] (WAL, synchronous FULL). Invariant: rows are only ever inserted;
/// `(session, seq)` is the primary key, so a concurrent writer at the same seq is rejected by the
/// database itself (reported as [`Error::SeqConflict`]). The `event` column holds the whole
/// event as JSON and is the only column decoded on read.
#[derive(Debug, Clone)]
pub struct SqliteEventLog {
    pool: SqlitePool,
}

fn backend(err: &sqlx::Error) -> Error {
    // sqlx database errors carry SQLite's message only, never bound values.
    Error::Backend(err.to_string())
}

fn to_i64(value: u64) -> Result<i64> {
    i64::try_from(value).map_err(|_| Error::Backend("seq out of range".to_owned()))
}

fn to_u64(value: i64) -> Result<u64> {
    u64::try_from(value).map_err(|_| Error::Backend("negative seq in store".to_owned()))
}

impl SqliteEventLog {
    /// Opens (creating if missing) the log at `path` and applies schema v1 when the file is new.
    /// A file with a newer schema is refused with [`Error::UnsupportedSchema`].
    pub async fn open(path: &Path) -> Result<Self> {
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Full)
            .busy_timeout(Duration::from_secs(5));
        let pool = SqlitePool::connect_with(options)
            .await
            .map_err(|e| backend(&e))?;
        let mut tx = pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(|e| backend(&e))?;
        let version: i64 = sqlx::query("PRAGMA user_version")
            .fetch_one(&mut *tx)
            .await
            .map_err(|e| backend(&e))?
            .try_get(0)
            .map_err(|e| backend(&e))?;
        if version > SCHEMA_VERSION {
            return Err(Error::UnsupportedSchema { found: version });
        }
        if version == 0 {
            sqlx::query(
                "CREATE TABLE IF NOT EXISTS events (session TEXT NOT NULL, seq INTEGER NOT NULL, \
                 at_unix_ms INTEGER NOT NULL, kind TEXT NOT NULL, event TEXT NOT NULL, \
                 PRIMARY KEY (session, seq)) STRICT",
            )
            .execute(&mut *tx)
            .await
            .map_err(|e| backend(&e))?;
            sqlx::query("PRAGMA user_version = 1")
                .execute(&mut *tx)
                .await
                .map_err(|e| backend(&e))?;
        }
        tx.commit().await.map_err(|e| backend(&e))?;
        Ok(Self { pool })
    }

    async fn append_impl(&self, events: Vec<Event>) -> Result<()> {
        let Some(first) = events.first() else {
            return Ok(());
        };
        let session = first.session.clone();
        let first_seq = first.seq;
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(|e| backend(&e))?;
        let next = next_seq_in(&mut tx, &session).await?;
        check_batch(&events, next)?;
        for ev in &events {
            let value = serde_json::to_value(&ev.kind)
                .map_err(|_| Error::Backend("event encode failed".to_owned()))?;
            let kind = value
                .get("type")
                .and_then(|t| t.as_str())
                .ok_or_else(|| Error::Backend("event has no type tag".to_owned()))?
                .to_owned();
            let json = serde_json::to_string(ev)
                .map_err(|_| Error::Backend("event encode failed".to_owned()))?;
            let res = sqlx::query(
                "INSERT INTO events (session, seq, at_unix_ms, kind, event) VALUES (?, ?, ?, ?, ?)",
            )
            .bind(ev.session.as_str())
            .bind(to_i64(ev.seq)?)
            .bind(ev.at_unix_ms)
            .bind(kind)
            .bind(json)
            .execute(&mut *tx)
            .await;
            if let Err(err) = res {
                return Err(match &err {
                    sqlx::Error::Database(db) if db.is_unique_violation() => Error::SeqConflict {
                        session: session.clone(),
                        expected: next,
                        got: first_seq,
                    },
                    _ => backend(&err),
                });
            }
        }
        tx.commit().await.map_err(|e| backend(&e))
    }

    async fn read_impl(&self, session: &SessionId, from: u64) -> Result<Vec<Event>> {
        let rows = sqlx::query(
            "SELECT seq, event FROM events WHERE session = ? AND seq >= ? ORDER BY seq",
        )
        .bind(session.as_str())
        .bind(to_i64(from)?)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| backend(&e))?;
        rows.iter()
            .map(|row| {
                let seq: i64 = row.try_get("seq").map_err(|e| backend(&e))?;
                let seq = to_u64(seq)?;
                let corrupt = || Error::Corrupt {
                    session: session.clone(),
                    seq,
                };
                let text: String = row.try_get("event").map_err(|_| corrupt())?;
                serde_json::from_str::<Event>(&text).map_err(|_| corrupt())
            })
            .collect()
    }

    async fn next_seq_impl(&self, session: &SessionId) -> Result<u64> {
        let mut conn = self.pool.acquire().await.map_err(|e| backend(&e))?;
        next_seq_in(&mut conn, session).await
    }
}

async fn next_seq_in(conn: &mut sqlx::SqliteConnection, session: &SessionId) -> Result<u64> {
    let next: i64 = sqlx::query("SELECT COALESCE(MAX(seq) + 1, 0) FROM events WHERE session = ?")
        .bind(session.as_str())
        .fetch_one(conn)
        .await
        .map_err(|e| backend(&e))?
        .try_get(0)
        .map_err(|e| backend(&e))?;
    to_u64(next)
}

impl EventLog for SqliteEventLog {
    fn append(&self, events: Vec<Event>) -> BoxFuture<'_, Result<()>> {
        Box::pin(self.append_impl(events))
    }

    fn read<'a>(&'a self, session: &'a SessionId, from: u64) -> BoxFuture<'a, Result<Vec<Event>>> {
        Box::pin(self.read_impl(session, from))
    }

    fn next_seq<'a>(&'a self, session: &'a SessionId) -> BoxFuture<'a, Result<u64>> {
        Box::pin(self.next_seq_impl(session))
    }
}
