#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aos_core::{
    BoxFuture, Effort, Event, EventKind, MicroUsd, ModelRef, ProviderId, RunEndReason, SessionId,
};
use aos_harness::approval::{ApprovalRequest, Approver, DenyAll};
use aos_harness::{AgentLoop, Error, RunOutcome, RunSpec};
use aos_model::fake::FakeProvider;
use aos_model::{ChatResponse, Cost, ModelCapabilities, Part, Role, SpendError, StopReason, Usage};
use aos_store::{EventLog, MemoryEventLog};
use aos_tools::{Risk, Tool, ToolContext, ToolOutput, ToolSet, ToolSpec};
use serde_json::json;

struct Tst {
    name: &'static str,
    risk: Risk,
    count: Arc<AtomicUsize>,
    fail: bool,
}

impl Tool for Tst {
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
        input: serde_json::Value,
    ) -> BoxFuture<'a, aos_tools::Result<ToolOutput>> {
        self.count.fetch_add(1, Ordering::SeqCst);
        let fail = self.fail;
        Box::pin(async move {
            if fail {
                Err(aos_tools::Error::InvalidInput("boom".into()))
            } else {
                Ok(ToolOutput {
                    content: format!("ran {input}"),
                    is_error: false,
                    shell: None,
                })
            }
        })
    }
}

struct Approve(bool);
impl Approver for Approve {
    fn approve<'a>(&'a self, _req: &'a ApprovalRequest) -> BoxFuture<'a, bool> {
        let v = self.0;
        Box::pin(async move { v })
    }
}

fn model() -> ModelRef {
    ModelRef::new(ProviderId::new("test").unwrap(), "m").unwrap()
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

fn resp(parts: Vec<Part>, stop: StopReason, cost: Cost) -> ChatResponse {
    ChatResponse {
        model: model(),
        parts,
        stop,
        usage: Usage {
            input: 10,
            output: 5,
            cache_read: 2,
            cache_write: 1,
        },
        cost,
    }
}

fn text(t: &str) -> Part {
    Part::Text { text: t.into() }
}

struct Rig {
    fake: Arc<FakeProvider>,
    log: Arc<MemoryEventLog>,
    agent: AgentLoop,
    danger: Arc<AtomicUsize>,
}

fn rig(approver: Arc<dyn Approver>) -> Rig {
    let fake =
        Arc::new(FakeProvider::new(ProviderId::new("test").unwrap(), 1).with_model("m", caps()));
    let log = Arc::new(MemoryEventLog::default());
    let danger = Arc::new(AtomicUsize::new(0));
    let mk = |name, risk, count: &Arc<AtomicUsize>, fail| {
        Arc::new(Tst {
            name,
            risk,
            count: Arc::clone(count),
            fail,
        }) as Arc<dyn Tool>
    };
    let other = Arc::new(AtomicUsize::new(0));
    let tools = ToolSet::new(vec![
        mk("echo", Risk::Reversible, &other, false),
        mk("read_only", Risk::ReadOnly, &other, false),
        mk("danger", Risk::Irreversible, &danger, false),
        mk("failing", Risk::Reversible, &other, true),
    ])
    .unwrap();
    let ctx: ToolContext = serde_json::from_value(json!({"sandbox": "sb", "root": "/w"})).unwrap();
    let provider: Arc<dyn aos_model::ModelProvider> = fake.clone();
    let events: Arc<dyn EventLog> = log.clone();
    let agent = AgentLoop::new(provider, events, tools, approver, ctx);
    Rig {
        fake,
        log,
        agent,
        danger,
    }
}

async fn run(r: &Rig, s: RunSpec) -> aos_harness::Result<RunOutcome> {
    r.agent.start(s, &|_: &Event| {}).await
}

async fn events(r: &Rig, session: &str) -> Vec<Event> {
    r.log
        .read(&SessionId::new(session).unwrap(), 0)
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

fn finished(evs: &[Event]) -> Vec<(String, bool)> {
    evs.iter()
        .filter_map(|e| match &e.kind {
            EventKind::ToolFinished {
                content, is_error, ..
            } => Some((content.clone(), *is_error)),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn runs_tool_then_completes() {
    let r = rig(Arc::new(DenyAll));
    r.fake.push(Ok(resp(
        vec![text("looking"), call("c1", "echo")],
        StopReason::ToolUse,
        Cost::Priced(MicroUsd(7)),
    )));
    r.fake.push(Ok(resp(
        vec![text("all "), text("done")],
        StopReason::EndTurn,
        Cost::Free,
    )));
    let seen = Mutex::new(Vec::new());
    let out = r
        .agent
        .start(spec("s", 5), &|e: &Event| seen.lock().unwrap().push(e.seq))
        .await
        .unwrap();
    assert_eq!(out.reason, RunEndReason::Completed);
    assert_eq!(out.turns, 2);
    assert_eq!(out.final_text.as_deref(), Some("all \ndone"));
    assert_eq!(out.spend.cost, MicroUsd(7));
    let evs = events(&r, "s").await;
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
    assert_eq!(*seen.lock().unwrap(), (0..7).collect::<Vec<u64>>());
    let reqs = r.fake.requests();
    assert_eq!(reqs.len(), 2);
    let last = reqs[1].messages.last().unwrap();
    assert_eq!(last.role, Role::User);
    assert!(matches!(
        &last.parts[0],
        Part::ToolResult { call_id, is_error: false, .. } if call_id == "c1"
    ));
}

#[tokio::test]
async fn requests_keep_model_tools_effort_system_fixed() {
    let r = rig(Arc::new(DenyAll));
    r.fake.push(Ok(resp(
        vec![call("c1", "read_only")],
        StopReason::ToolUse,
        Cost::Free,
    )));
    r.fake
        .push(Ok(resp(vec![text("ok")], StopReason::EndTurn, Cost::Free)));
    run(&r, spec("s", 5)).await.unwrap();
    let reqs = r.fake.requests();
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[0].model, reqs[1].model);
    assert_eq!(reqs[0].tools, reqs[1].tools);
    assert_eq!(reqs[0].effort, Some(Effort::Low));
    assert_eq!(reqs[0].effort, reqs[1].effort);
    assert_eq!(reqs[0].system, reqs[1].system);
    assert!(!reqs[0].system.is_empty());
    assert_eq!(reqs[0].max_output_tokens, 1000);
    assert_eq!(reqs[0].tools.len(), 4);
    for q in &reqs {
        assert_eq!(q.cache.len(), 1);
        assert_eq!(q.cache[0].after_message, q.messages.len() - 1);
        assert!(q.advisor.is_none());
    }
    assert_eq!(reqs[1].messages.len(), 3);
}

#[tokio::test]
async fn advisor_is_carried_on_every_request() {
    let mut r = rig(Arc::new(DenyAll));
    let advisor = ModelRef::new(ProviderId::new("test").unwrap(), "adv").unwrap();
    r.agent = r.agent.with_advisor(Some(advisor.clone()));
    r.fake.push(Ok(resp(
        vec![call("c1", "read_only")],
        StopReason::ToolUse,
        Cost::Free,
    )));
    r.fake
        .push(Ok(resp(vec![text("ok")], StopReason::EndTurn, Cost::Free)));
    run(&r, spec("s", 5)).await.unwrap();
    let reqs = r.fake.requests();
    assert_eq!(reqs.len(), 2);
    for q in &reqs {
        assert_eq!(q.advisor.as_ref(), Some(&advisor));
    }
}

#[tokio::test]
async fn irreversible_denied_by_default() {
    let r = rig(Arc::new(DenyAll));
    r.fake.push(Ok(resp(
        vec![call("c1", "danger")],
        StopReason::ToolUse,
        Cost::Free,
    )));
    r.fake
        .push(Ok(resp(vec![text("ok")], StopReason::EndTurn, Cost::Free)));
    run(&r, spec("s", 5)).await.unwrap();
    assert_eq!(r.danger.load(Ordering::SeqCst), 0);
    let evs = events(&r, "s").await;
    assert!(evs.iter().any(|e| matches!(
        &e.kind,
        EventKind::ToolApproval {
            approved: false,
            ..
        }
    )));
    assert_eq!(
        finished(&evs),
        [(
            "denied: irreversible tool calls need the user's approval".to_owned(),
            true
        )]
    );
}

#[tokio::test]
async fn irreversible_runs_when_approved() {
    let r = rig(Arc::new(Approve(true)));
    r.fake.push(Ok(resp(
        vec![call("c1", "danger")],
        StopReason::ToolUse,
        Cost::Free,
    )));
    r.fake
        .push(Ok(resp(vec![text("ok")], StopReason::EndTurn, Cost::Free)));
    run(&r, spec("s", 5)).await.unwrap();
    assert_eq!(r.danger.load(Ordering::SeqCst), 1);
    let evs = events(&r, "s").await;
    assert!(
        evs.iter()
            .any(|e| matches!(&e.kind, EventKind::ToolApproval { approved: true, .. }))
    );
    assert!(!finished(&evs)[0].1);
}

const IRREVERSIBLE_ORDER: [&str; 8] = [
    "session_started",
    "run_started",
    "model_responded",
    "tool_started",
    "tool_approval",
    "tool_finished",
    "model_responded",
    "run_ended",
];

#[tokio::test]
async fn irreversible_approved_logs_started_approval_finished() {
    let r = rig(Arc::new(Approve(true)));
    r.fake.push(Ok(resp(
        vec![call("c1", "danger")],
        StopReason::ToolUse,
        Cost::Free,
    )));
    r.fake
        .push(Ok(resp(vec![text("ok")], StopReason::EndTurn, Cost::Free)));
    run(&r, spec("s", 5)).await.unwrap();
    let evs = events(&r, "s").await;
    assert_eq!(kind_names(&evs), IRREVERSIBLE_ORDER);
    match (&evs[3].kind, &evs[4].kind, &evs[5].kind) {
        (
            EventKind::ToolStarted { call_id: a, .. },
            EventKind::ToolApproval {
                call_id: b,
                approved,
                ..
            },
            EventKind::ToolFinished { call_id: c, .. },
        ) => {
            assert_eq!((a.as_str(), b.as_str(), c.as_str()), ("c1", "c1", "c1"));
            assert!(*approved);
        }
        other => panic!("unexpected tool events: {other:?}"),
    }
    assert_eq!(r.danger.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn irreversible_denied_logs_started_approval_finished() {
    let r = rig(Arc::new(DenyAll));
    r.fake.push(Ok(resp(
        vec![call("c1", "danger")],
        StopReason::ToolUse,
        Cost::Free,
    )));
    r.fake
        .push(Ok(resp(vec![text("ok")], StopReason::EndTurn, Cost::Free)));
    run(&r, spec("s", 5)).await.unwrap();
    let evs = events(&r, "s").await;
    assert_eq!(kind_names(&evs), IRREVERSIBLE_ORDER);
    match (&evs[3].kind, &evs[4].kind, &evs[5].kind) {
        (
            EventKind::ToolStarted { call_id: a, .. },
            EventKind::ToolApproval {
                call_id: b,
                approved,
                ..
            },
            EventKind::ToolFinished { call_id: c, .. },
        ) => {
            assert_eq!((a.as_str(), b.as_str(), c.as_str()), ("c1", "c1", "c1"));
            assert!(!*approved);
        }
        other => panic!("unexpected tool events: {other:?}"),
    }
    assert_eq!(r.danger.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn budget_exceeded_ends_cleanly() {
    let r = rig(Arc::new(DenyAll));
    r.fake
        .push(Err(aos_model::Error::Spend(SpendError::BudgetExceeded {
            cap: MicroUsd(10),
            spent: MicroUsd(9),
            requested: MicroUsd(5),
        })));
    let out = run(&r, spec("s", 5)).await.unwrap();
    assert_eq!(out.reason, RunEndReason::BudgetExceeded);
    assert_eq!(out.turns, 0);
    let evs = events(&r, "s").await;
    match &evs.last().unwrap().kind {
        EventKind::RunEnded { reason, detail } => {
            assert_eq!(*reason, RunEndReason::BudgetExceeded);
            assert!(detail.as_deref().unwrap().contains("cap"));
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test]
async fn turn_limit_stops_run() {
    let r = rig(Arc::new(DenyAll));
    for i in 0..3 {
        r.fake.push(Ok(resp(
            vec![call(&format!("c{i}"), "echo")],
            StopReason::ToolUse,
            Cost::Free,
        )));
    }
    let out = run(&r, spec("s", 2)).await.unwrap();
    assert_eq!(out.reason, RunEndReason::TurnLimit);
    assert_eq!(out.turns, 2);
    assert_eq!(r.fake.requests().len(), 2);
    let evs = events(&r, "s").await;
    assert_eq!(kind_names(&evs).last().unwrap(), "run_ended");
}

#[tokio::test]
async fn tool_error_becomes_error_result() {
    let r = rig(Arc::new(DenyAll));
    r.fake.push(Ok(resp(
        vec![call("c1", "failing"), call("c2", "nope")],
        StopReason::ToolUse,
        Cost::Free,
    )));
    r.fake
        .push(Ok(resp(vec![text("ok")], StopReason::EndTurn, Cost::Free)));
    let out = run(&r, spec("s", 5)).await.unwrap();
    assert_eq!(out.reason, RunEndReason::Completed);
    let evs = events(&r, "s").await;
    let fin = finished(&evs);
    assert_eq!(fin.len(), 2);
    assert!(fin[0].1 && fin[0].0.contains("boom"));
    assert!(fin[1].1);
}

#[tokio::test]
async fn start_refuses_existing_session() {
    let r = rig(Arc::new(DenyAll));
    r.fake
        .push(Ok(resp(vec![text("ok")], StopReason::EndTurn, Cost::Free)));
    run(&r, spec("s", 5)).await.unwrap();
    let before = events(&r, "s").await.len();
    let err = run(&r, spec("s", 5)).await.unwrap_err();
    assert!(matches!(err, Error::SessionExists(_)));
    assert_eq!(events(&r, "s").await.len(), before);
    assert!(matches!(
        run(&r, spec("t", 0)).await,
        Err(Error::InvalidSpec(_))
    ));
    let mut zero = spec("t", 1);
    zero.max_output_tokens = 0;
    assert!(matches!(run(&r, zero).await, Err(Error::InvalidSpec(_))));
}

#[tokio::test]
async fn per_turn_spend_logged() {
    let r = rig(Arc::new(DenyAll));
    r.fake.push(Ok(resp(
        vec![call("c1", "echo")],
        StopReason::ToolUse,
        Cost::Priced(MicroUsd(100)),
    )));
    r.fake.push(Ok(resp(
        vec![text("ok")],
        StopReason::EndTurn,
        Cost::Unknown,
    )));
    let out = run(&r, spec("s", 5)).await.unwrap();
    let evs = events(&r, "s").await;
    let spends: Vec<_> = evs
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::ModelResponded {
                turn,
                spend,
                cost_known,
                ..
            } => Some((*turn, *spend, *cost_known)),
            _ => None,
        })
        .collect();
    assert_eq!(spends.len(), 2);
    assert_eq!(
        (spends[0].0, spends[0].1.cost, spends[0].2),
        (1, MicroUsd(100), true)
    );
    assert_eq!(spends[0].1.input_tokens, 10);
    assert_eq!(spends[0].1.output_tokens, 5);
    assert_eq!(spends[0].1.cache_read_tokens, 2);
    assert_eq!(spends[0].1.cache_write_tokens, 1);
    assert_eq!(
        (spends[1].0, spends[1].1.cost, spends[1].2),
        (2, MicroUsd(0), false)
    );
    assert_eq!(out.spend.cost, MicroUsd(100));
    assert_eq!(out.spend.output_tokens, 10);
}
