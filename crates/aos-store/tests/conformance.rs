#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use aos_core::{Effort, Event, EventKind, MicroUsd, RequestId, SessionId, Tier};
use aos_store::{
    Error, EventLog, EventStore, MemoryEventLog, PgEventLog, SqliteEventLog, open_event_log,
};

fn sid(name: &str) -> SessionId {
    SessionId::new(name).unwrap()
}

fn request(name: &str, seq: u64, at: i64, text: &str) -> Event {
    Event {
        session: sid(name),
        seq,
        at_unix_ms: at,
        node: None,
        kind: EventKind::RequestReceived {
            request: RequestId::new("req-1").unwrap(),
            text: text.to_owned(),
            workdir: String::new(),
        },
    }
}

fn attempt(name: &str, seq: u64, model: &str, passed: bool, reason: &str) -> Event {
    Event {
        session: sid(name),
        seq,
        at_unix_ms: 5,
        node: None,
        kind: EventKind::AttemptRecorded {
            session: sid("node-1"),
            model: model.to_owned(),
            effort: Some(Effort::Low),
            passed,
            cost: MicroUsd(3),
            reason: reason.to_owned(),
            kind: "rust-fn".to_owned(),
            planned_complexity: 1,
            complexity: 2,
            advisor: Some(Tier::Opus),
            interrupted: false,
            budget: MicroUsd(0),
        },
    }
}

async fn t_append_read_next(log: &dyn EventStore) {
    let s = sid("s1");
    assert_eq!(log.next_seq(&s).await.unwrap(), 0);
    log.append(vec![request("s1", 0, 1, "a"), request("s1", 1, 2, "b")])
        .await
        .unwrap();
    log.append(vec![request("s1", 2, 3, "c")]).await.unwrap();
    let all = log.read(&s, 0).await.unwrap();
    assert_eq!(all.iter().map(|e| e.seq).collect::<Vec<_>>(), vec![0, 1, 2]);
    assert_eq!(
        log.read(&s, 2).await.unwrap(),
        vec![request("s1", 2, 3, "c")]
    );
    assert!(log.read(&s, 3).await.unwrap().is_empty());
    assert_eq!(log.next_seq(&s).await.unwrap(), 3);
    log.append(Vec::new()).await.unwrap();
}

async fn t_gapless(log: &dyn EventStore) {
    let s = sid("s1");
    let err = log
        .append(vec![request("s1", 1, 1, "a")])
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        Error::SeqConflict {
            expected: 0,
            got: 1,
            ..
        }
    ));
    let err = log
        .append(vec![request("s1", 0, 1, "a"), request("s1", 2, 1, "b")])
        .await
        .unwrap_err();
    assert!(matches!(err, Error::InvalidBatch(_)));
    assert_eq!(log.next_seq(&s).await.unwrap(), 0);
    assert!(log.read(&s, 0).await.unwrap().is_empty());
}

async fn t_conflict_on_duplicate(log: &dyn EventStore) {
    log.append(vec![request("s1", 0, 1, "a")]).await.unwrap();
    let err = log
        .append(vec![request("s1", 0, 1, "b")])
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        Error::SeqConflict {
            expected: 1,
            got: 0,
            ..
        }
    ));
    assert_eq!(log.read(&sid("s1"), 0).await.unwrap().len(), 1);
}

async fn t_unknown_rejected(log: &dyn EventStore) {
    let mut ev = request("s1", 0, 1, "a");
    ev.kind = EventKind::Unknown;
    let err = log.append(vec![ev]).await.unwrap_err();
    assert!(matches!(err, Error::InvalidBatch(_)));
    assert_eq!(log.next_seq(&sid("s1")).await.unwrap(), 0);
}

async fn t_sessions_order(log: &dyn EventStore) {
    log.append(vec![request("b", 0, 20, "x"), request("b", 1, 21, "y")])
        .await
        .unwrap();
    log.append(vec![request("a", 0, 10, "x")]).await.unwrap();
    log.append(vec![request("Z", 0, 30, "x")]).await.unwrap();
    let infos = log.sessions().await.unwrap();
    let ids: Vec<_> = infos
        .iter()
        .map(|i| i.session.as_str().to_owned())
        .collect();
    assert_eq!(ids, vec!["Z", "a", "b"]);
    assert_eq!(infos[2].last_seq, 1);
    assert_eq!(infos[2].started_at_unix_ms, 20);
}

async fn t_request_sessions(log: &dyn EventStore) {
    log.append(vec![request("old", 0, 10, "x")]).await.unwrap();
    log.append(vec![
        request("new", 0, 99, "x"),
        request("new", 1, 100, "y"),
    ])
    .await
    .unwrap();
    log.append(vec![attempt(
        "not-a-request",
        0,
        "claude-haiku-5-5",
        true,
        "",
    )])
    .await
    .unwrap();
    let infos = log.request_sessions().await.unwrap();
    assert_eq!(infos.len(), 2);
    assert_eq!(infos[0].session.as_str(), "new");
    assert_eq!(infos[0].last_seq, 1);
    assert_eq!(infos[0].started_at_unix_ms, 99);
    assert_eq!(infos[1].session.as_str(), "old");
}

async fn t_routing(log: &dyn EventStore) {
    log.append(vec![
        request("r1", 0, 1, "x"),
        attempt("r1", 1, "claude-haiku-5-5", true, ""),
        attempt("r1", 2, "claude-haiku-5-5", false, "cancelled"),
        attempt(
            "r1",
            3,
            "claude-haiku-5-5",
            false,
            "the request spend cap was reached",
        ),
        attempt("r1", 4, "mystery-model", true, ""),
        attempt("r1", 5, "claude-sonnet-5-5", false, "tests failed"),
    ])
    .await
    .unwrap();
    log.append(vec![request("r0", 0, 1, "x")]).await.unwrap();
    let obs = log.routing_observations().await.unwrap();
    assert_eq!(obs.len(), 2);
    assert_eq!(obs[0].tier, Tier::Haiku);
    assert!(obs[0].passed);
    assert_eq!(obs[0].advisor, Some(Tier::Opus));
    assert_eq!(obs[1].tier, Tier::Sonnet);
    assert!(!obs[1].passed);
    let sessions = log.routing_sessions().await.unwrap();
    assert_eq!(sessions, vec![sid("r1")]);
}

async fn t_large_and_unicode(log: &dyn EventStore) {
    let big = "x".repeat(2_000_000);
    let uni = "zażółć gęślą jaźń \u{1F980} 日本語 \"quoted\" \\ back\nline";
    log.append(vec![request("s1", 0, 1, &big), request("s1", 1, 2, uni)])
        .await
        .unwrap();
    let read = log.read(&sid("s1"), 0).await.unwrap();
    assert_eq!(
        read,
        vec![request("s1", 0, 1, &big), request("s1", 1, 2, uni)]
    );
}

async fn t_concurrent_one_wins(log: Arc<dyn EventStore>) {
    let mut tasks = Vec::new();
    for i in 0..6 {
        let log = Arc::clone(&log);
        tasks.push(tokio::spawn(async move {
            log.append(vec![request("s1", 0, 1, &format!("w{i}"))])
                .await
        }));
    }
    let mut ok = 0;
    for task in tasks {
        match task.await.unwrap() {
            Ok(()) => ok += 1,
            Err(Error::SeqConflict { .. }) => {}
            Err(other) => panic!("unexpected {other}"),
        }
    }
    assert_eq!(ok, 1);
    assert_eq!(log.read(&sid("s1"), 0).await.unwrap().len(), 1);
}

macro_rules! suite {
    ($($name:ident),* $(,)?) => {
        mod memory {
            use super::*;
            $(#[tokio::test] async fn $name() { super::$name(&MemoryEventLog::default()).await; })*
        }
        mod sqlite {
            use super::*;
            $(#[tokio::test] async fn $name() {
                let dir = tempfile::tempdir().unwrap();
                let log = SqliteEventLog::open(&dir.path().join("l.db")).await.unwrap();
                super::$name(&log).await;
            })*
        }
        mod postgres {
            use super::*;
            $(#[tokio::test] async fn $name() {
                let Some(fx) = PgFixture::new().await else { return };
                super::$name(&fx.log).await;
                fx.drop_schema().await;
            })*
        }
    };
}

suite!(
    t_append_read_next,
    t_gapless,
    t_conflict_on_duplicate,
    t_unknown_rejected,
    t_sessions_order,
    t_request_sessions,
    t_routing,
    t_large_and_unicode,
);

struct PgFixture {
    admin: sqlx::PgPool,
    schema: String,
    log: PgEventLog,
}

impl PgFixture {
    async fn new() -> Option<Self> {
        let Ok(url) = std::env::var("AOS_TEST_PG_URL") else {
            println!("skip: AOS_TEST_PG_URL is not set");
            return None;
        };
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let schema = format!("aos_t_{}_{n}", std::process::id());
        let admin = sqlx::PgPool::connect(&url).await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
            .execute(&admin)
            .await
            .unwrap();
        let log = PgEventLog::connect_in(&url, Some(&schema)).await.unwrap();
        Some(Self { admin, schema, log })
    }

    async fn drop_schema(&self) {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP SCHEMA {} CASCADE",
            self.schema
        )))
        .execute(&self.admin)
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn memory_concurrent_one_wins() {
    t_concurrent_one_wins(Arc::new(MemoryEventLog::default())).await;
}

#[tokio::test]
async fn sqlite_concurrent_one_wins() {
    let dir = tempfile::tempdir().unwrap();
    let log = SqliteEventLog::open(&dir.path().join("l.db"))
        .await
        .unwrap();
    t_concurrent_one_wins(Arc::new(log)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn postgres_concurrent_one_wins() {
    let Some(fx) = PgFixture::new().await else {
        return;
    };
    let log = fx.log.clone();
    t_concurrent_one_wins(Arc::new(log)).await;
    fx.drop_schema().await;
}

#[tokio::test]
async fn postgres_unknown_kind_row_reads_as_unknown() {
    let Some(fx) = PgFixture::new().await else {
        return;
    };
    let json = r#"{"session":"s1","seq":0,"at_unix_ms":1,"kind":{"type":"from_the_future","x":1}}"#;
    sqlx::query("INSERT INTO events VALUES ('s1', 0, 1, 'from_the_future', $1)")
        .bind(json)
        .execute(fx.log.pool())
        .await
        .unwrap();
    let read = fx.log.read(&sid("s1"), 0).await.unwrap();
    assert!(matches!(read[0].kind, EventKind::Unknown));
    let stored: String = sqlx::query_scalar("SELECT event FROM events")
        .fetch_one(fx.log.pool())
        .await
        .unwrap();
    assert_eq!(stored, json);
    fx.drop_schema().await;
}

#[tokio::test]
async fn postgres_migration_is_idempotent_and_refuses_newer() {
    let Some(fx) = PgFixture::new().await else {
        return;
    };
    let url = std::env::var("AOS_TEST_PG_URL").unwrap();
    fx.log.append(vec![request("s1", 0, 1, "a")]).await.unwrap();
    let again = PgEventLog::connect_in(&url, Some(&fx.schema))
        .await
        .unwrap();
    assert_eq!(again.next_seq(&sid("s1")).await.unwrap(), 1);
    sqlx::query("INSERT INTO aos_schema VALUES (99)")
        .execute(fx.log.pool())
        .await
        .unwrap();
    let err = PgEventLog::connect_in(&url, Some(&fx.schema))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::UnsupportedSchema { found: 99 }));
    fx.drop_schema().await;
}

#[tokio::test]
async fn connect_error_never_contains_the_password() {
    let url = "postgres://user:hunter2secret@127.0.0.1:1/db?connect_timeout=1";
    let err = PgEventLog::connect(url).await.unwrap_err();
    let text = err.to_string();
    assert!(!text.contains("hunter2secret"), "{text}");
}

#[tokio::test]
async fn open_event_log_picks_the_backend() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.db");
    let log = open_event_log(path.to_str().unwrap()).await.unwrap();
    log.append(vec![request("s1", 0, 1, "a")]).await.unwrap();
    let other = dir.path().join("b.db");
    let log = open_event_log(&format!("sqlite:{}", other.display()))
        .await
        .unwrap();
    assert_eq!(log.next_seq(&sid("s1")).await.unwrap(), 0);
    if let Ok(url) = std::env::var("AOS_TEST_PG_URL") {
        assert!(open_event_log(&url).await.is_ok());
    }
}
