#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! End to end through the real Anthropic adapter (wiremock) and the real SQLite store.

use std::collections::VecDeque;
use std::io::Cursor;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aos_cli::app::{Deps, RunOpts, resume_task, run_task};
use aos_cli::approve::TerminalApprover;
use aos_cli::args::SandboxChoice;
use aos_core::{Event, EventKind, MicroUsd, RunEndReason, SessionId};
use aos_llm::retry::RetryPolicy;
use aos_llm::{AnthropicProvider, ApiKey, ClientConfig};
use aos_model::{SpendLedger, SpendLimit};
use aos_store::{EventLog, SqliteEventLog};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

const MESSAGES: &str = "/v1/messages";

fn fixture(rel: &str) -> String {
    let p = format!("{}/tests/fixtures/{rel}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(p).unwrap()
}

/// Pops one scripted SSE body per `/v1/messages` call and records the ledger's charged amount
/// at the moment each call arrives.
struct Script {
    bodies: Mutex<VecDeque<String>>,
    ledger: Arc<SpendLedger>,
    charged_at_call: Arc<Mutex<Vec<u64>>>,
}

impl Respond for Script {
    fn respond(&self, _request: &Request) -> ResponseTemplate {
        self.charged_at_call
            .lock()
            .unwrap()
            .push(self.ledger.charged().0);
        match self.bodies.lock().unwrap().pop_front() {
            Some(body) => ResponseTemplate::new(200).set_body_raw(body, "text/event-stream"),
            None => ResponseTemplate::new(500),
        }
    }
}

struct Harness {
    server: MockServer,
    ledger: Arc<SpendLedger>,
    charged_at_call: Arc<Mutex<Vec<u64>>>,
    provider: Arc<AnthropicProvider>,
}

async fn harness(cap: u64, script: &[&str]) -> Harness {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages/count_tokens"))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw("{\"input_tokens\": 2095}", "application/json"),
        )
        .mount(&server)
        .await;
    let ledger = Arc::new(SpendLedger::new(SpendLimit {
        cap: MicroUsd(cap),
        max_requests_per_minute: 1_000,
    }));
    let charged_at_call = Arc::new(Mutex::new(Vec::new()));
    Mock::given(method("POST"))
        .and(path(MESSAGES))
        .respond_with(Script {
            bodies: Mutex::new(script.iter().map(|n| fixture(n)).collect()),
            ledger: ledger.clone(),
            charged_at_call: charged_at_call.clone(),
        })
        .mount(&server)
        .await;
    let config = ClientConfig {
        base_url: server.uri(),
        timeout: Duration::from_secs(5),
        retry: RetryPolicy {
            max_retries: 0,
            base_delay: Duration::from_millis(1),
            max_delay: Duration::from_millis(5),
            max_retry_after: Duration::from_secs(60),
        },
    };
    let key = ApiKey::from_lookup(|_| Some("sk-test".to_owned())).unwrap();
    let provider = Arc::new(AnthropicProvider::new(config, key, ledger.clone()).unwrap());
    Harness {
        server,
        ledger,
        charged_at_call,
        provider,
    }
}

fn deps(h: &Harness, interactive: bool) -> Deps {
    Deps {
        provider: h.provider.clone(),
        ledger: h.ledger.clone(),
        approver: Arc::new(TerminalApprover::new(
            Box::new(Cursor::new(Vec::new())),
            Box::new(std::io::sink()),
            interactive,
        )),
    }
}

fn opts(workdir: &Path, max_turns: u32) -> RunOpts {
    RunOpts {
        task: "read notes.txt and report".to_owned(),
        workdir: workdir.to_path_buf(),
        model: "claude-sonnet-5-5".to_owned(),
        effort: None,
        max_turns,
        max_output_tokens: 1024,
        session: Some("e2e-session".to_owned()),
        sandbox: SandboxChoice::None,
    }
}

async fn events(db: &Path) -> Vec<Event> {
    let log = SqliteEventLog::open(db).await.unwrap();
    log.read(&SessionId::new("e2e-session").unwrap(), 0)
        .await
        .unwrap()
}

fn kind_names(evs: &[Event]) -> Vec<&'static str> {
    evs.iter()
        .map(|e| match &e.kind {
            EventKind::SessionStarted { .. } => "session_started",
            EventKind::RunStarted { .. } => "run_started",
            EventKind::ModelResponded { .. } => "model_responded",
            EventKind::ToolStarted { .. } => "tool_started",
            EventKind::ToolApproval { .. } => "tool_approval",
            EventKind::ToolFinished { .. } => "tool_finished",
            EventKind::RunEnded { .. } => "run_ended",
            _ => "other",
        })
        .collect()
}

fn run_end_reason(evs: &[Event]) -> RunEndReason {
    match &evs.last().unwrap().kind {
        EventKind::RunEnded { reason, .. } => *reason,
        other => panic!("last event is not run_ended: {other:?}"),
    }
}

async fn message_posts(h: &Harness) -> usize {
    h.server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path() == MESSAGES)
        .count()
}

#[tokio::test]
async fn e2e_run_reads_file_and_completes() {
    let h = harness(1_000_000_000, &["read_file.sse", "end_turn.sse"]).await;
    let work = tempfile::tempdir().unwrap();
    let dbdir = tempfile::tempdir().unwrap();
    let db = dbdir.path().join("events.db");
    std::fs::write(
        work.path().join("notes.txt"),
        "hello from the seeded file\n",
    )
    .unwrap();

    let mut out = Vec::new();
    let code = run_task(opts(work.path(), 10), deps(&h, false), &db, &mut out)
        .await
        .unwrap();
    let text = String::from_utf8(out).unwrap();
    assert_eq!(code, 0, "output:\n{text}");
    assert!(text.contains("remaining"), "output:\n{text}");

    let evs = events(&db).await;
    assert_eq!(
        kind_names(&evs),
        [
            "session_started",
            "run_started",
            "model_responded",
            "tool_started",
            "tool_finished",
            "model_responded",
            "run_ended"
        ]
    );
    assert_eq!(run_end_reason(&evs), RunEndReason::Completed);
    let finished = evs
        .iter()
        .find_map(|e| match &e.kind {
            EventKind::ToolFinished {
                content, is_error, ..
            } => Some((content.clone(), *is_error)),
            _ => None,
        })
        .unwrap();
    assert!(!finished.1);
    assert!(finished.0.contains("hello from the seeded file"));
    assert_eq!(message_posts(&h).await, 2);
}

#[tokio::test]
async fn e2e_budget_cap_stops_before_send() {
    let h = harness(1, &["read_file.sse"]).await;
    let work = tempfile::tempdir().unwrap();
    let dbdir = tempfile::tempdir().unwrap();
    let db = dbdir.path().join("events.db");

    let mut out = Vec::new();
    let code = run_task(opts(work.path(), 10), deps(&h, false), &db, &mut out)
        .await
        .unwrap();
    assert_eq!(code, 3, "output:\n{}", String::from_utf8_lossy(&out));
    assert_eq!(message_posts(&h).await, 0);
    let evs = events(&db).await;
    assert_eq!(run_end_reason(&evs), RunEndReason::BudgetExceeded);
}

#[tokio::test]
async fn e2e_resume_after_turn_limit() {
    let h = harness(1_000_000_000, &["read_file.sse"]).await;
    let work = tempfile::tempdir().unwrap();
    let dbdir = tempfile::tempdir().unwrap();
    let db = dbdir.path().join("events.db");
    std::fs::write(work.path().join("notes.txt"), "resume me\n").unwrap();

    let mut out = Vec::new();
    let code = run_task(opts(work.path(), 1), deps(&h, false), &db, &mut out)
        .await
        .unwrap();
    assert_eq!(code, 4, "output:\n{}", String::from_utf8_lossy(&out));
    let first = events(&db).await;
    assert_eq!(run_end_reason(&first), RunEndReason::TurnLimit);
    let prior: u64 = first
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::ModelResponded { spend, .. } => Some(spend.cost.0),
            _ => None,
        })
        .sum();
    assert!(prior > 0, "first turn must have a nonzero cost");

    // A fresh server, ledger and provider: a new process. The resumed call must see the prior
    // spend already charged to the new ledger (ADR-0015).
    let h2 = harness(1_000_000_000, &["end_turn.sse"]).await;
    let mut out = Vec::new();
    let code = resume_task("e2e-session", 10, deps(&h2, false), &db, &mut out)
        .await
        .unwrap();
    assert_eq!(code, 0, "output:\n{}", String::from_utf8_lossy(&out));
    let seen = h2.charged_at_call.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    assert!(
        seen[0] >= prior,
        "charged {} at the resumed call, prior spend {prior}",
        seen[0]
    );

    let evs = events(&db).await;
    let seqs: Vec<u64> = evs.iter().map(|e| e.seq).collect();
    let expected: Vec<u64> = (0..evs.len() as u64).collect();
    assert_eq!(seqs, expected);
    assert_eq!(run_end_reason(&evs), RunEndReason::Completed);
    let resumed_starts = evs
        .iter()
        .filter(|e| matches!(e.kind, EventKind::RunStarted { resumed: true, .. }))
        .count();
    assert_eq!(resumed_starts, 1);
}

#[tokio::test]
async fn e2e_bash_denied_when_non_interactive() {
    let h = harness(1_000_000_000, &["bash_touch.sse", "end_turn.sse"]).await;
    let work = tempfile::tempdir().unwrap();
    let dbdir = tempfile::tempdir().unwrap();
    let db = dbdir.path().join("events.db");

    let mut out = Vec::new();
    let code = run_task(opts(work.path(), 10), deps(&h, false), &db, &mut out)
        .await
        .unwrap();
    assert_eq!(code, 0, "output:\n{}", String::from_utf8_lossy(&out));
    assert!(!work.path().join("made").exists());
    let evs = events(&db).await;
    assert!(evs.iter().any(|e| matches!(
        e.kind,
        EventKind::ToolApproval {
            approved: false,
            ..
        }
    )));
    assert!(
        evs.iter()
            .any(|e| matches!(e.kind, EventKind::ToolFinished { is_error: true, .. }))
    );
}
