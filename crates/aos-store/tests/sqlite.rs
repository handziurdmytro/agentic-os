#![allow(clippy::unwrap_used, clippy::expect_used)]

use aos_core::{Effort, Event, EventKind, MicroUsd, RequestId, SessionId, Tier};
use aos_store::{Error, EventIndex, EventLog, SqliteEventLog};
use sqlx::Row;
use sqlx::sqlite::SqliteConnectOptions;

fn session() -> SessionId {
    SessionId::new("s1").unwrap()
}

fn event(seq: u64) -> Event {
    Event {
        session: session(),
        seq,
        at_unix_ms: 7,
        node: None,
        kind: EventKind::RequestReceived {
            request: RequestId::new("req-1").unwrap(),
            text: format!("event {seq}"),
            workdir: String::new(),
        },
    }
}

async fn raw(path: &std::path::Path) -> sqlx::SqlitePool {
    sqlx::SqlitePool::connect_with(SqliteConnectOptions::new().filename(path))
        .await
        .unwrap()
}

#[tokio::test]
async fn round_trip_survives_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("log.db");
    let log = SqliteEventLog::open(&path).await.unwrap();
    log.append(vec![event(0), event(1)]).await.unwrap();
    log.append(vec![event(2)]).await.unwrap();
    drop(log);
    let log = SqliteEventLog::open(&path).await.unwrap();
    let read = log.read(&session(), 0).await.unwrap();
    assert_eq!(read, vec![event(0), event(1), event(2)]);
    assert_eq!(log.read(&session(), 2).await.unwrap(), vec![event(2)]);
    assert_eq!(log.next_seq(&session()).await.unwrap(), 3);
    let other = SessionId::new("other").unwrap();
    assert_eq!(log.next_seq(&other).await.unwrap(), 0);
}

#[tokio::test]
async fn concurrent_writers_one_wins() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("log.db");
    let a = SqliteEventLog::open(&path).await.unwrap();
    let b = SqliteEventLog::open(&path).await.unwrap();
    let (ra, rb) = tokio::join!(a.append(vec![event(0)]), b.append(vec![event(0)]));
    let oks = [&ra, &rb].iter().filter(|r| r.is_ok()).count();
    assert_eq!(oks, 1, "{ra:?} {rb:?}");
    let err = ra.err().or(rb.err()).unwrap();
    assert!(matches!(err, Error::SeqConflict { .. }), "{err:?}");
    assert_eq!(a.read(&session(), 0).await.unwrap().len(), 1);
}

#[tokio::test]
async fn wrong_first_seq_conflicts() {
    let dir = tempfile::tempdir().unwrap();
    let log = SqliteEventLog::open(&dir.path().join("log.db"))
        .await
        .unwrap();
    let err = log.append(vec![event(1)]).await.unwrap_err();
    assert!(matches!(
        err,
        Error::SeqConflict {
            expected: 0,
            got: 1,
            ..
        }
    ));
    log.append(vec![event(0)]).await.unwrap();
    let err = log.append(vec![event(0)]).await.unwrap_err();
    assert!(matches!(
        err,
        Error::SeqConflict {
            expected: 1,
            got: 0,
            ..
        }
    ));
}

const FUTURE: &str = r#"{"session":"s1","seq":0,"at_unix_ms":5,"node":null,"kind":{"type":"from_the_future","x":1}}"#;

#[tokio::test]
async fn future_kind_row_reads_as_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("log.db");
    let log = SqliteEventLog::open(&path).await.unwrap();
    let pool = raw(&path).await;
    sqlx::query("INSERT INTO events (session, seq, at_unix_ms, kind, event) VALUES ('s1', 0, 5, 'from_the_future', ?)")
        .bind(FUTURE)
        .execute(&pool)
        .await
        .unwrap();
    let read = log.read(&session(), 0).await.unwrap();
    assert_eq!(read.len(), 1);
    assert!(matches!(read[0].kind, EventKind::Unknown));
    let row = sqlx::query("SELECT event FROM events WHERE session = 's1' AND seq = 0")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(row.get::<String, _>("event"), FUTURE);
}

#[tokio::test]
async fn newer_schema_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("log.db");
    drop(SqliteEventLog::open(&path).await.unwrap());
    let pool = raw(&path).await;
    sqlx::query("PRAGMA user_version = 2")
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;
    let err = SqliteEventLog::open(&path).await.unwrap_err();
    assert!(matches!(err, Error::UnsupportedSchema { found: 2 }));
}

#[tokio::test]
async fn corrupt_row_is_typed_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("log.db");
    let log = SqliteEventLog::open(&path).await.unwrap();
    log.append(vec![event(0)]).await.unwrap();
    let pool = raw(&path).await;
    sqlx::query("INSERT INTO events (session, seq, at_unix_ms, kind, event) VALUES ('s1', 1, 5, 'x', 'not json')")
        .execute(&pool)
        .await
        .unwrap();
    let err = log.read(&session(), 0).await.unwrap_err();
    assert!(matches!(err, Error::Corrupt { seq: 1, .. }), "{err:?}");
    assert!(!err.to_string().contains("json"));
}

#[tokio::test]
async fn sessions_lists_each_session_once() {
    let dir = tempfile::tempdir().unwrap();
    let log = SqliteEventLog::open(&dir.path().join("log.db"))
        .await
        .unwrap();
    log.append(vec![event(0), event(1), event(2)])
        .await
        .unwrap();
    let mut other = event(0);
    other.session = SessionId::new("s0").unwrap();
    other.at_unix_ms = 9;
    log.append(vec![other]).await.unwrap();
    let list = log.sessions().await.unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].session.as_str(), "s0");
    assert_eq!((list[0].last_seq, list[0].started_at_unix_ms), (0, 9));
    assert_eq!(list[1].session, session());
    assert_eq!((list[1].last_seq, list[1].started_at_unix_ms), (2, 7));
}

#[tokio::test]
async fn request_sessions_lists_only_request_roots_newest_first() {
    let dir = tempfile::tempdir().unwrap();
    let log = SqliteEventLog::open(&dir.path().join("log.db"))
        .await
        .unwrap();
    let mut old = event(0);
    old.session = SessionId::new("old").unwrap();
    old.at_unix_ms = 5;
    let mut new = event(0);
    new.session = SessionId::new("new").unwrap();
    new.at_unix_ms = 50;
    let mut new1 = event(1);
    new1.session = SessionId::new("new").unwrap();
    let mut attempt = event(0);
    attempt.session = SessionId::new("new-a-1").unwrap();
    attempt.kind = EventKind::UserMessage { text: "x".into() };
    log.append(vec![old]).await.unwrap();
    log.append(vec![new, new1]).await.unwrap();
    log.append(vec![attempt]).await.unwrap();
    let list = log.request_sessions().await.unwrap();
    let ids: Vec<&str> = list.iter().map(|i| i.session.as_str()).collect();
    assert_eq!(ids, ["new", "old"]);
    assert_eq!((list[0].last_seq, list[0].started_at_unix_ms), (1, 50));
}

fn attempt(seq: u64, passed: bool, reason: &str, interrupted: bool, model: &str) -> Event {
    Event {
        session: SessionId::new("req-a").unwrap(),
        seq,
        at_unix_ms: 7,
        node: None,
        kind: EventKind::AttemptRecorded {
            session: SessionId::new(format!("req-a-n-{seq}")).unwrap(),
            model: model.into(),
            effort: Some(Effort::Low),
            passed,
            cost: MicroUsd(10),
            reason: reason.into(),
            kind: "rust-fn".into(),
            planned_complexity: 2,
            complexity: 3,
            advisor: Some(Tier::Opus),
            interrupted,
            budget: MicroUsd(0),
        },
    }
}

#[tokio::test]
async fn routing_observations_skip_interrupted_attempts() {
    let dir = tempfile::tempdir().unwrap();
    let log = SqliteEventLog::open(&dir.path().join("log.db"))
        .await
        .unwrap();
    let other = Event {
        session: SessionId::new("req-b").unwrap(),
        seq: 0,
        at_unix_ms: 7,
        node: None,
        kind: EventKind::AttemptRecorded {
            session: SessionId::new("req-b-n-1").unwrap(),
            model: "claude-sonnet-5-5".into(),
            effort: Some(Effort::Medium),
            passed: false,
            cost: MicroUsd(4),
            reason: "tests failed".into(),
            kind: String::new(),
            planned_complexity: 0,
            complexity: 0,
            advisor: None,
            interrupted: false,
            budget: MicroUsd(0),
        },
    };
    log.append(vec![
        event_in("req-a", 0),
        attempt(1, true, "", false, "claude-haiku-5-5"),
        attempt(2, false, "cancelled", false, "claude-haiku-5-5"),
        attempt(
            3,
            false,
            "the request spend cap was reached during an attempt",
            false,
            "claude-haiku-5-5",
        ),
        attempt(4, false, "x", true, "claude-haiku-5-5"),
        attempt(
            5,
            false,
            "the agent failed: boom",
            false,
            "claude-haiku-5-5",
        ),
        attempt(6, true, "", false, "mystery-model"),
    ])
    .await
    .unwrap();
    log.append(vec![other]).await.unwrap();
    let obs = log.routing_observations().await.unwrap();
    assert_eq!(obs.len(), 3);
    assert_eq!(obs[0].tier, Tier::Haiku);
    assert!(obs[0].passed);
    assert_eq!((obs[0].kind.as_str(), obs[0].complexity), ("rust-fn", 3));
    assert_eq!(obs[0].advisor, Some(Tier::Opus));
    assert!(!obs[1].passed);
    assert_eq!((obs[2].kind.as_str(), obs[2].complexity), ("", 0));
    let sessions = log.routing_sessions().await.unwrap();
    assert_eq!(sessions.len(), 2);
}

fn event_in(session: &str, seq: u64) -> Event {
    Event {
        session: SessionId::new(session).unwrap(),
        seq,
        at_unix_ms: 7,
        node: None,
        kind: EventKind::RequestReceived {
            request: RequestId::new("req-1").unwrap(),
            text: "t".into(),
            workdir: String::new(),
        },
    }
}
