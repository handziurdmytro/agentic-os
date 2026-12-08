#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use aos_cli::stats::import;
use aos_core::{Effort, Event, EventKind, MicroUsd, RequestId, SessionId};
use aos_store::{EventLog, SqliteEventLog};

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
