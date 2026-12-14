use aos_core::{BoxFuture, Event, RoutingObservation, SessionId};
use sqlx::postgres::{PgConnectOptions, PgPool, PgPoolOptions};
use sqlx::{PgConnection, Row};

use crate::{
    Error, EventIndex, EventLog, Result, SessionInfo, check_batch, corrupt_at, kind_tag,
    observation_of, session_info, session_of,
};

const SCHEMA_VERSION: i64 = 1;
const MIGRATION_LOCK: i64 = 0x414f_5300;

#[derive(Debug, Clone)]
pub struct PgEventLog {
    pool: PgPool,
}

fn backend(err: &sqlx::Error) -> Error {
    Error::Backend(err.to_string())
}

fn redact(message: &str, url: &str) -> String {
    let mut out = message.replace(url, "<redacted-url>");
    if let Some((_, rest)) = url.split_once("://")
        && let Some((userinfo, _)) = rest.rsplit_once('@')
        && let Some((_, password)) = userinfo.split_once(':')
        && !password.is_empty()
    {
        out = out.replace(password, "<redacted>");
    }
    out
}

fn to_i64(value: u64) -> Result<i64> {
    i64::try_from(value).map_err(|_| Error::Backend("seq out of range".to_owned()))
}

fn to_u64(value: i64) -> Result<u64> {
    u64::try_from(value).map_err(|_| Error::Backend("negative seq in store".to_owned()))
}

impl PgEventLog {
    pub async fn connect(url: &str) -> Result<Self> {
        Self::connect_in(url, None).await
    }

    pub async fn connect_in(url: &str, schema: Option<&str>) -> Result<Self> {
        let fail = |e: sqlx::Error| Error::Backend(redact(&e.to_string(), url));
        let mut options: PgConnectOptions = url.parse().map_err(fail)?;
        if let Some(schema) = schema {
            options = options.options([("search_path", schema)]);
        }
        let pool = PgPoolOptions::new()
            .max_connections(8)
            .acquire_timeout(std::time::Duration::from_secs(5))
            .connect_with(options)
            .await
            .map_err(fail)?;
        let log = Self { pool };
        log.migrate().await.map_err(|e| match e {
            Error::Backend(m) => Error::Backend(redact(&m, url)),
            other => other,
        })?;
        Ok(log)
    }

    async fn migrate(&self) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(|e| backend(&e))?;
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(MIGRATION_LOCK)
            .execute(&mut *tx)
            .await
            .map_err(|e| backend(&e))?;
        sqlx::query("CREATE TABLE IF NOT EXISTS aos_schema (version BIGINT NOT NULL)")
            .execute(&mut *tx)
            .await
            .map_err(|e| backend(&e))?;
        let version: Option<i64> = sqlx::query("SELECT MAX(version) FROM aos_schema")
            .fetch_one(&mut *tx)
            .await
            .map_err(|e| backend(&e))?
            .try_get(0)
            .map_err(|e| backend(&e))?;
        let version = version.unwrap_or(0);
        if version > SCHEMA_VERSION {
            return Err(Error::UnsupportedSchema { found: version });
        }
        if version == 0 {
            sqlx::query(
                "CREATE TABLE IF NOT EXISTS events (session TEXT NOT NULL, seq BIGINT NOT NULL, \
                 at_unix_ms BIGINT NOT NULL, kind TEXT NOT NULL, event TEXT NOT NULL, \
                 PRIMARY KEY (session, seq))",
            )
            .execute(&mut *tx)
            .await
            .map_err(|e| backend(&e))?;
            sqlx::query("INSERT INTO aos_schema (version) VALUES ($1)")
                .bind(SCHEMA_VERSION)
                .execute(&mut *tx)
                .await
                .map_err(|e| backend(&e))?;
        }
        tx.commit().await.map_err(|e| backend(&e))
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    async fn append_impl(&self, events: Vec<Event>) -> Result<()> {
        let Some(first) = events.first() else {
            return Ok(());
        };
        let session = first.session.clone();
        let first_seq = first.seq;
        let mut tx = self.pool.begin().await.map_err(|e| backend(&e))?;
        let next = next_seq_in(&mut tx, &session).await?;
        check_batch(&events, next)?;
        for ev in &events {
            let kind = kind_tag(ev)?;
            let json = serde_json::to_string(ev)
                .map_err(|_| Error::Backend("event encode failed".to_owned()))?;
            let res = sqlx::query(
                "INSERT INTO events (session, seq, at_unix_ms, kind, event) \
                 VALUES ($1, $2, $3, $4, $5)",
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
        tx.commit().await.map_err(|err| match &err {
            sqlx::Error::Database(db) if db.is_unique_violation() => Error::SeqConflict {
                session: session.clone(),
                expected: next,
                got: first_seq,
            },
            _ => backend(&err),
        })
    }

    async fn read_impl(&self, session: &SessionId, from: u64) -> Result<Vec<Event>> {
        let rows = sqlx::query(
            "SELECT seq, event FROM events WHERE session = $1 AND seq >= $2 ORDER BY seq",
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

    async fn infos(&self, sql: &'static str) -> Result<Vec<SessionInfo>> {
        let rows = sqlx::query(sql)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| backend(&e))?;
        rows.iter()
            .map(|row| {
                let id: String = row.try_get("session").map_err(|e| backend(&e))?;
                let last: i64 = row.try_get("last_seq").map_err(|e| backend(&e))?;
                let started: i64 = row.try_get("started").map_err(|e| backend(&e))?;
                session_info(id, last, started)
            })
            .collect()
    }

    async fn routing_observations_impl(&self) -> Result<Vec<RoutingObservation>> {
        let rows = sqlx::query(
            "SELECT session, seq, event FROM events WHERE kind = 'attempt_recorded' \
             ORDER BY session COLLATE \"C\", seq",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(|e| backend(&e))?;
        let mut out = Vec::new();
        for row in &rows {
            let id: String = row.try_get("session").map_err(|e| backend(&e))?;
            let seq: i64 = row.try_get("seq").map_err(|e| backend(&e))?;
            let corrupt = || corrupt_at(&id, seq);
            let text: String = row.try_get("event").map_err(|_| corrupt())?;
            let event: Event = serde_json::from_str(&text).map_err(|_| corrupt())?;
            if let Some(o) = observation_of(&event.kind) {
                out.push(o);
            }
        }
        Ok(out)
    }

    async fn routing_sessions_impl(&self) -> Result<Vec<SessionId>> {
        let rows = sqlx::query(
            "SELECT session FROM events WHERE kind = 'attempt_recorded' GROUP BY session \
             ORDER BY session COLLATE \"C\"",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(|e| backend(&e))?;
        rows.iter()
            .map(|row| {
                let id: String = row.try_get("session").map_err(|e| backend(&e))?;
                session_of(id)
            })
            .collect()
    }
}

async fn next_seq_in(conn: &mut PgConnection, session: &SessionId) -> Result<u64> {
    let next: i64 = sqlx::query("SELECT COALESCE(MAX(seq) + 1, 0) FROM events WHERE session = $1")
        .bind(session.as_str())
        .fetch_one(conn)
        .await
        .map_err(|e| backend(&e))?
        .try_get(0)
        .map_err(|e| backend(&e))?;
    to_u64(next)
}

impl EventLog for PgEventLog {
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

impl EventIndex for PgEventLog {
    fn sessions(&self) -> BoxFuture<'_, Result<Vec<SessionInfo>>> {
        Box::pin(self.infos(
            "SELECT session, MAX(seq) AS last_seq, \
             COALESCE(MIN(CASE WHEN seq = 0 THEN at_unix_ms END), 0)::BIGINT AS started \
             FROM events GROUP BY session ORDER BY session COLLATE \"C\"",
        ))
    }

    fn request_sessions(&self) -> BoxFuture<'_, Result<Vec<SessionInfo>>> {
        Box::pin(self.infos(
            "SELECT e.session AS session, e.at_unix_ms AS started, \
             (SELECT MAX(seq) FROM events WHERE session = e.session) AS last_seq \
             FROM events e WHERE e.seq = 0 AND e.kind = 'request_received' \
             ORDER BY e.at_unix_ms DESC, e.session COLLATE \"C\"",
        ))
    }

    fn routing_observations(&self) -> BoxFuture<'_, Result<Vec<RoutingObservation>>> {
        Box::pin(self.routing_observations_impl())
    }

    fn routing_sessions(&self) -> BoxFuture<'_, Result<Vec<SessionId>>> {
        Box::pin(self.routing_sessions_impl())
    }
}
