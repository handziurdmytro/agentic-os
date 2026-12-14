#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use aos_cli::stats::{StatsReport, import, show};
use aos_core::{Effort, Event, EventKind, MicroUsd, RequestId, SessionId};
use aos_store::{EventIndex, EventLog, SqliteEventLog};

fn ev(session: &str, seq: u64, kind: EventKind) -> Event {
    Event {
        session: SessionId::new(session).unwrap(),
        seq,
        at_unix_ms: 1,
        node: None,
        kind,
    }
}

fn old_attempt() -> EventKind {
    serde_json::from_str(
        r#"{"type":"attempt_recorded","session":"s-n-1","model":"claude-haiku-5-5","effort":"low","passed":true,"cost":9}"#,
    )
    .unwrap()
}

async fn source(path: &std::path::Path, request: &str) {
    let log = SqliteEventLog::open(path).await.unwrap();
    log.append(vec![
        ev(
            request,
            0,
            EventKind::RequestReceived {
                request: RequestId::new("r").unwrap(),
                text: "t".into(),
                workdir: String::new(),
            },
        ),
        ev(request, 1, old_attempt()),
    ])
    .await
    .unwrap();
    log.append(vec![ev(
        "unrelated",
        0,
        EventKind::RequestReceived {
            request: RequestId::new("u").unwrap(),
            text: "t".into(),
            workdir: String::new(),
        },
    )])
    .await
    .unwrap();
}

#[tokio::test]
async fn import_copies_routing_sessions_once() {
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a.db");
    let b = dir.path().join("b.db");
    let main = dir.path().join("state/main.db");
    source(&a, "req-a").await;
    source(&b, "req-b").await;
    let mut out = Vec::new();
    let r = import(&main, &[a.clone(), b.clone()], &mut out)
        .await
        .unwrap();
    assert_eq!((r.imported, r.skipped, r.events), (2, 0, 4));
    let again = import(&main, &[a, b], &mut out).await.unwrap();
    assert_eq!((again.imported, again.skipped, again.events), (0, 2, 0));
    let log = SqliteEventLog::open(&main).await.unwrap();
    let obs = log.routing_observations().await.unwrap();
    assert_eq!(obs.len(), 2);
    assert_eq!((obs[0].kind.as_str(), obs[0].complexity), ("", 0));
    assert_eq!(obs[0].effort, Effort::Low);
    assert_eq!(obs[0].cost, MicroUsd(9));
    assert_eq!(log.sessions().await.unwrap().len(), 2);
}

#[tokio::test]
async fn import_refuses_a_missing_source() {
    let dir = tempfile::tempdir().unwrap();
    let mut out = Vec::new();
    let err = import(
        &dir.path().join("main.db"),
        &[dir.path().join("nope.db")],
        &mut out,
    )
    .await;
    assert!(err.is_err());
    assert!(!dir.path().join("nope.db").exists());
}

fn attempt(model: &str, passed: bool, cost: u64) -> EventKind {
    serde_json::from_value(serde_json::json!({
        "type": "attempt_recorded",
        "session": "s-n-1",
        "model": model,
        "effort": "low",
        "passed": passed,
        "cost": cost,
        "kind": "rust-fn",
        "complexity": 2
    }))
    .unwrap()
}

async fn seeded(path: &std::path::Path) {
    let log = SqliteEventLog::open(path).await.unwrap();
    let mut events = vec![ev(
        "req",
        0,
        EventKind::RequestReceived {
            request: RequestId::new("r").unwrap(),
            text: "t".into(),
            workdir: String::new(),
        },
    )];
    for i in 0..20u64 {
        events.push(ev(
            "req",
            1 + i,
            attempt("claude-haiku-5-5", i % 5 != 0, 10_000),
        ));
    }
    events.push(ev("req", 21, attempt("claude-sonnet-5-5", true, 50_000)));
    log.append(events).await.unwrap();
}

#[tokio::test]
async fn stats_prints_buckets_and_picks_as_a_table() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("main.db");
    seeded(&db).await;
    let mut out = Vec::new();
    let report = show(&db, false, &mut out).await.unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("kind"));
    assert!(text.contains("rust-fn"));
    assert!(text.contains("haiku/low"));
    assert!(text.contains("80%"));
    assert!(text.contains("$0.0100"));
    assert!(text.contains("router picks"));
    assert_eq!(report.buckets.len(), 2);
    assert_eq!(report.picks.len(), 1);
    assert_eq!(report.picks[0].source.as_str(), "stats");
    assert_eq!(report.picks[0].n, 20);
}

#[tokio::test]
async fn stats_json_matches_the_report() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("main.db");
    seeded(&db).await;
    let mut out = Vec::new();
    let report = show(&db, true, &mut out).await.unwrap();
    let parsed: StatsReport = serde_json::from_slice(&out).unwrap();
    assert_eq!(parsed, report);
    let raw: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(raw["buckets"][0]["rung"]["tier"], "haiku");
    assert_eq!(raw["buckets"][0]["mean_cost"], 10_000);
}

#[tokio::test]
async fn stats_on_an_empty_database_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("state/main.db");
    let mut out = Vec::new();
    let report = show(&db, false, &mut out).await.unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), "no observations yet\n");
    assert!(report.buckets.is_empty() && report.picks.is_empty());
}
