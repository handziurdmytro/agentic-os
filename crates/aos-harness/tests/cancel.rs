#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use aos_core::{
    BoxFuture, Effort, Event, EventKind, ModelRef, ProviderId, RunEndReason, SessionId,
};
use aos_harness::approval::{ApprovalRequest, Approver, DenyAll};
use aos_harness::{AgentLoop, CancelToken, RunOutcome, RunSpec};
use aos_model::fake::FakeProvider;
use aos_model::{
    ChatRequest, ChatResponse, Cost, ModelCapabilities, ModelProvider, Part, StopReason, Usage,
};
use aos_store::{EventLog, MemoryEventLog};
use aos_tools::{Risk, Tool, ToolContext, ToolOutput, ToolSet, ToolSpec};
use serde_json::json;

struct Counted {
    name: &'static str,
    risk: Risk,
    count: Arc<AtomicUsize>,
    cancel: Option<CancelToken>,
}

impl Tool for Counted {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.name.into(),
            description: "test tool".into(),
            input_schema: json!({"type": "object"}),
            risk: self.risk,
            strict: true,
        }
    }
    fn execute<'a>(
        &'a self,
        _ctx: &'a ToolContext,
        _input: serde_json::Value,
    ) -> BoxFuture<'a, aos_tools::Result<ToolOutput>> {
        Box::pin(async move {
            self.count.fetch_add(1, Ordering::SeqCst);
            if let Some(token) = &self.cancel {
                token.cancel();
            }
            Ok(ToolOutput {
                content: format!("{} done", self.name),
                is_error: false,
                shell: None,
            })
        })
    }
}

struct NeverAnswers;
impl Approver for NeverAnswers {
    fn approve<'a>(&'a self, _req: &'a ApprovalRequest) -> BoxFuture<'a, bool> {
        Box::pin(std::future::pending())
    }
}

struct Hang {
    id: ProviderId,
    sends: Arc<AtomicUsize>,
}

impl ModelProvider for Hang {
    fn provider(&self) -> &ProviderId {
        &self.id
    }
    fn capabilities(&self, _model: &str) -> Option<ModelCapabilities> {
        Some(caps())
    }
    fn send(&self, _request: ChatRequest) -> BoxFuture<'_, aos_model::Result<ChatResponse>> {
        Box::pin(async move {
            self.sends.fetch_add(1, Ordering::SeqCst);
            std::future::pending().await
        })
    }
    fn count_tokens(&self, _request: ChatRequest) -> BoxFuture<'_, aos_model::Result<u64>> {
        Box::pin(async { Ok(1) })
    }
}

fn pid() -> ProviderId {
    ProviderId::new("test").unwrap()
}

fn model() -> ModelRef {
    ModelRef::new(pid(), "m").unwrap()
}

fn caps() -> ModelCapabilities {
    ModelCapabilities {
        context_window: 100_000,
        max_output: 10_000,
        tool_use: true,
        effort: true,
        prompt_cache: true,
        advisor: true,
        structured_output: true,
        exact_token_count: true,
    }
}

fn spec(session: &str, max_turns: u32) -> RunSpec {
    RunSpec {
        session: SessionId::new(session).unwrap(),
        task: "do it".into(),
        model: model(),
        effort: Some(Effort::Low),
        workdir: "/w".into(),
        max_turns,
        max_output_tokens: 1000,
    }
}

fn call(id: &str, name: &str) -> Part {
    Part::ToolCall {
        id: id.into(),
        name: name.into(),
        input: json!({"x": 1}),
    }
}

fn resp(parts: Vec<Part>, stop: StopReason) -> ChatResponse {
    ChatResponse {
        model: model(),
        parts,
        stop,
        usage: Usage {
            input: 10,
            output: 5,
            cache_read: 0,
            cache_write: 0,
        },
        cost: Cost::Priced(aos_core::MicroUsd(100)),
    }
}

fn ctx() -> ToolContext {
    serde_json::from_value(json!({"sandbox": "sb", "root": "/w"})).unwrap()
}

struct Counts {
    stop: Arc<AtomicUsize>,
    echo: Arc<AtomicUsize>,
    danger: Arc<AtomicUsize>,
}

impl Counts {
    fn new() -> Self {
        Self {
            stop: Arc::new(AtomicUsize::new(0)),
            echo: Arc::new(AtomicUsize::new(0)),
            danger: Arc::new(AtomicUsize::new(0)),
        }
    }
}

fn tools(counts: &Counts, token: &CancelToken) -> ToolSet {
    let mk = |name, risk, count: &Arc<AtomicUsize>, cancel: Option<CancelToken>| {
        Arc::new(Counted {
            name,
            risk,
            count: Arc::clone(count),
            cancel,
        }) as Arc<dyn Tool>
    };
    ToolSet::new(vec![
        mk("stop", Risk::Reversible, &counts.stop, Some(token.clone())),
        mk("echo", Risk::Reversible, &counts.echo, None),
        mk("danger", Risk::Irreversible, &counts.danger, None),
    ])
    .unwrap()
}

fn fake() -> Arc<FakeProvider> {
    Arc::new(FakeProvider::new(pid(), 1).with_model("m", caps()))
}

fn agent(
    provider: Arc<dyn ModelProvider>,
    log: &Arc<MemoryEventLog>,
    counts: &Counts,
    approver: Arc<dyn Approver>,
    token: &CancelToken,
) -> AgentLoop {
    let events: Arc<dyn EventLog> = log.clone();
    AgentLoop::new(provider, events, tools(counts, token), approver, ctx())
        .with_cancel(token.clone())
}

async fn events(log: &MemoryEventLog, session: &str) -> Vec<Event> {
    log.read(&SessionId::new(session).unwrap(), 0)
        .await
        .unwrap()
}

fn kind_names(evs: &[Event]) -> Vec<String> {
    evs.iter()
        .map(|e| {
            serde_json::to_value(&e.kind).unwrap()["type"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect()
}

fn started_ids(evs: &[Event]) -> Vec<String> {
    evs.iter()
        .filter_map(|e| match &e.kind {
            EventKind::ToolStarted { call_id, .. } => Some(call_id.clone()),
            _ => None,
        })
        .collect()
}

fn last_end(evs: &[Event]) -> Option<RunEndReason> {
    match evs.last().map(|e| &e.kind) {
        Some(EventKind::RunEnded { reason, .. }) => Some(*reason),
        _ => None,
    }
}

async fn run(agent: &AgentLoop, s: RunSpec) -> RunOutcome {
    tokio::time::timeout(Duration::from_secs(5), agent.start(s, &|_: &Event| {}))
        .await
        .expect("run did not end within 5 s")
        .unwrap()
}

fn cancel_later(token: &CancelToken) {
    let token = token.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        token.cancel();
    });
}

#[tokio::test]
async fn cancel_before_start_makes_no_model_call() {
    let fake = fake();
    fake.push(Ok(resp(vec![], StopReason::EndTurn)));
    let log = Arc::new(MemoryEventLog::default());
    let counts = Counts::new();
    let token = CancelToken::default();
    token.cancel();
    token.cancel();
    assert!(token.is_cancelled());
    let a = agent(fake.clone(), &log, &counts, Arc::new(DenyAll), &token);

    let out = run(&a, spec("s", 5)).await;

    assert_eq!(out.reason, RunEndReason::Cancelled);
    assert_eq!(out.turns, 0);
    assert!(fake.requests().is_empty());
    let evs = events(&log, "s").await;
    assert_eq!(
        kind_names(&evs),
        ["session_started", "run_started", "run_ended"]
    );
    assert_eq!(
        evs[2].kind,
        EventKind::RunEnded {
            reason: RunEndReason::Cancelled,
            detail: None
        }
    );
}

#[tokio::test]
async fn cancel_aborts_inflight_model_call() {
    let sends = Arc::new(AtomicUsize::new(0));
    let provider = Arc::new(Hang {
        id: pid(),
        sends: Arc::clone(&sends),
    });
    let log = Arc::new(MemoryEventLog::default());
    let counts = Counts::new();
    let token = CancelToken::default();
    let a = agent(provider, &log, &counts, Arc::new(DenyAll), &token);
    cancel_later(&token);

    let out = run(&a, spec("s", 5)).await;

    assert_eq!(out.reason, RunEndReason::Cancelled);
    assert_eq!(sends.load(Ordering::SeqCst), 1);
    let evs = events(&log, "s").await;
    assert_eq!(
        kind_names(&evs),
        ["session_started", "run_started", "run_ended"]
    );
    assert_eq!(last_end(&evs), Some(RunEndReason::Cancelled));
}

#[tokio::test]
async fn cancel_between_tool_calls_leaves_rest_unstarted() {
    let fake = fake();
    fake.push(Ok(resp(
        vec![call("c1", "stop"), call("c2", "echo")],
        StopReason::ToolUse,
    )));
    let log = Arc::new(MemoryEventLog::default());
    let counts = Counts::new();
    let token = CancelToken::default();
    let a = agent(fake.clone(), &log, &counts, Arc::new(DenyAll), &token);

    let out = run(&a, spec("s", 5)).await;

    assert_eq!(out.reason, RunEndReason::Cancelled);
    assert_eq!(counts.stop.load(Ordering::SeqCst), 1);
    assert_eq!(counts.echo.load(Ordering::SeqCst), 0);
    assert_eq!(fake.requests().len(), 1);
    let evs = events(&log, "s").await;
    assert_eq!(started_ids(&evs), ["c1"]);
    assert_eq!(
        kind_names(&evs),
        [
            "session_started",
            "run_started",
            "model_responded",
            "tool_started",
            "tool_finished",
            "run_ended"
        ]
    );
    assert_eq!(
        evs[4].kind,
        EventKind::ToolFinished {
            call_id: "c1".into(),
            content: "stop done".into(),
            is_error: false
        }
    );
    assert_eq!(last_end(&evs), Some(RunEndReason::Cancelled));
}

#[tokio::test]
async fn cancelled_session_resumes() {
    let fake = fake();
    fake.push(Ok(resp(
        vec![call("c1", "stop"), call("c2", "echo")],
        StopReason::ToolUse,
    )));
    let log = Arc::new(MemoryEventLog::default());
    let counts = Counts::new();
    let token = CancelToken::default();
    let first = agent(fake.clone(), &log, &counts, Arc::new(DenyAll), &token);
    let out = run(&first, spec("s", 5)).await;
    assert_eq!(out.reason, RunEndReason::Cancelled);

    fake.push(Ok(resp(
        vec![Part::Text {
            text: "all done".into(),
        }],
        StopReason::EndTurn,
    )));
    let fresh = CancelToken::default();
    let second = agent(fake.clone(), &log, &counts, Arc::new(DenyAll), &fresh);
    let out = second
        .resume(&SessionId::new("s").unwrap(), 5, &|_: &Event| {})
        .await
        .unwrap();

    assert_eq!(out.reason, RunEndReason::Completed);
    assert_eq!(out.final_text.as_deref(), Some("all done"));
    assert_eq!(counts.stop.load(Ordering::SeqCst), 1);
    assert_eq!(counts.echo.load(Ordering::SeqCst), 1);
    let evs = events(&log, "s").await;
    assert_eq!(started_ids(&evs), ["c1", "c2"]);
    assert_eq!(last_end(&evs), Some(RunEndReason::Completed));
    let reqs = fake.requests();
    assert_eq!(reqs.len(), 2);
    let results = serde_json::to_value(reqs[1].messages.last().unwrap()).unwrap();
    let text = results.to_string();
    assert!(text.contains("stop done"), "{text}");
    assert!(text.contains("echo done"), "{text}");
}

#[tokio::test]
async fn cancel_during_approval_denies_without_running() {
    let fake = fake();
    fake.push(Ok(resp(
        vec![call("c1", "danger"), call("c2", "echo")],
        StopReason::ToolUse,
    )));
    let log = Arc::new(MemoryEventLog::default());
    let counts = Counts::new();
    let token = CancelToken::default();
    let a = agent(fake.clone(), &log, &counts, Arc::new(NeverAnswers), &token);
    cancel_later(&token);

    let out = run(&a, spec("s", 5)).await;

    assert_eq!(out.reason, RunEndReason::Cancelled);
    assert_eq!(counts.danger.load(Ordering::SeqCst), 0);
    assert_eq!(counts.echo.load(Ordering::SeqCst), 0);
    let evs = events(&log, "s").await;
    assert_eq!(
        kind_names(&evs),
        [
            "session_started",
            "run_started",
            "model_responded",
            "tool_started",
            "tool_approval",
            "tool_finished",
            "run_ended"
        ]
    );
    assert_eq!(
        evs[4].kind,
        EventKind::ToolApproval {
            call_id: "c1".into(),
            approved: false,
            reason: String::new(),
        }
    );
    assert_eq!(
        evs[5].kind,
        EventKind::ToolFinished {
            call_id: "c1".into(),
            content: "cancelled by the user before approval".into(),
            is_error: true
        }
    );
    assert_eq!(last_end(&evs), Some(RunEndReason::Cancelled));
}

#[tokio::test]
async fn cancel_during_rate_limit_wait_ends_run() {
    let fake = fake();
    fake.push(Err(aos_model::Error::Spend(
        aos_model::SpendError::RateLimited {
            max_per_minute: 1,
            retry_after_ms: 60_000,
        },
    )));
    let log = Arc::new(MemoryEventLog::default());
    let counts = Counts::new();
    let token = CancelToken::default();
    let a = agent(fake.clone(), &log, &counts, Arc::new(DenyAll), &token);
    cancel_later(&token);

    let out = run(&a, spec("s", 5)).await;

    assert_eq!(out.reason, RunEndReason::Cancelled);
    assert_eq!(fake.requests().len(), 1);
    let evs = events(&log, "s").await;
    assert_eq!(
        kind_names(&evs),
        ["session_started", "run_started", "run_ended"]
    );
}

#[tokio::test]
async fn cancelled_returns_at_once_when_already_set() {
    let token = CancelToken::default();
    token.cancel();
    let clone = token.clone();

    assert!(
        tokio::time::timeout(Duration::from_millis(100), token.cancelled())
            .await
            .is_ok()
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(100), clone.cancelled())
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn cancel_after_last_turn_ends_cancelled_not_turn_limit() {
    let fake = fake();
    fake.push(Ok(resp(vec![call("c1", "stop")], StopReason::ToolUse)));
    let log = Arc::new(MemoryEventLog::default());
    let counts = Counts::new();
    let token = CancelToken::default();
    let a = agent(fake.clone(), &log, &counts, Arc::new(DenyAll), &token);

    let out = run(&a, spec("s", 1)).await;

    assert_eq!(out.reason, RunEndReason::Cancelled);
    assert_eq!(out.turns, 1);
    assert_eq!(counts.stop.load(Ordering::SeqCst), 1);
    assert_eq!(fake.requests().len(), 1);
    let evs = events(&log, "s").await;
    assert_eq!(last_end(&evs), Some(RunEndReason::Cancelled));
}
