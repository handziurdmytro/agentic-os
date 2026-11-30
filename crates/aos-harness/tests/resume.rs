#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aos_core::{
    BoxFuture, Event, EventKind, MicroUsd, ModelRef, ProviderId, RunEndReason, SessionId, Spend,
};
use aos_harness::approval::{ApprovalRequest, Approver, DenyAll};
use aos_harness::state::project;
use aos_harness::{AgentLoop, Error, RunSpec};
use aos_model::fake::FakeProvider;
use aos_model::{
    ChatMessage, ChatResponse, Cost, ModelCapabilities, Part, Role, StopReason, Usage,
};
use aos_store::{EventLog, MemoryEventLog};
use aos_tools::{Risk, Tool, ToolContext, ToolOutput, ToolSet, ToolSpec};
use serde_json::json;

struct Tst {
    name: &'static str,
    risk: Risk,
    count: Arc<AtomicUsize>,
}

impl Tool for Tst {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.name.into(),
            description: "test tool".into(),
            input_schema: json!({"type": "object"}),
            risk: self.risk,
        }
    }
    fn execute<'a>(
        &'a self,
        _ctx: &'a ToolContext,
        input: serde_json::Value,
    ) -> BoxFuture<'a, aos_tools::Result<ToolOutput>> {
        self.count.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            Ok(ToolOutput {
                content: format!("ran {input}"),
                is_error: false,
            })
        })
    }
}

struct Approve;
impl Approver for Approve {
    fn approve<'a>(&'a self, _req: &'a ApprovalRequest) -> BoxFuture<'a, bool> {
        Box::pin(async { true })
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
            cache_read: 2,
            cache_write: 1,
        },
        cost: Cost::Priced(MicroUsd(7)),
    }
}

fn text(t: &str) -> Part {
    Part::Text { text: t.into() }
}

struct Rig {
    fake: Arc<FakeProvider>,
    agent: AgentLoop,
    danger: Arc<AtomicUsize>,
    echo: Arc<AtomicUsize>,
}

fn tool_vec(
    danger: &Arc<AtomicUsize>,
    echo: &Arc<AtomicUsize>,
    with_extra: bool,
) -> Vec<Arc<dyn Tool>> {
    let mk = |name, risk, c: &Arc<AtomicUsize>| {
        Arc::new(Tst {
            name,
            risk,
            count: Arc::clone(c),
        }) as Arc<dyn Tool>
    };
    let mut v = vec![
        mk("echo", Risk::Reversible, echo),
        mk("danger", Risk::Irreversible, danger),
    ];
    if with_extra {
        v.push(mk("extra", Risk::ReadOnly, echo));
    }
    v
}

fn rig_with(log: &Arc<MemoryEventLog>, approver: Arc<dyn Approver>, with_extra: bool) -> Rig {
    let fake =
        Arc::new(FakeProvider::new(ProviderId::new("test").unwrap(), 1).with_model("m", caps()));
    let danger = Arc::new(AtomicUsize::new(0));
    let echo = Arc::new(AtomicUsize::new(0));
    let tools = ToolSet::new(tool_vec(&danger, &echo, with_extra)).unwrap();
    let ctx: ToolContext = serde_json::from_value(json!({"sandbox": "sb", "root": "/w"})).unwrap();
    let provider: Arc<dyn aos_model::ModelProvider> = fake.clone();
    let events: Arc<dyn EventLog> = log.clone();
    let agent = AgentLoop::new(provider, events, tools, approver, ctx);
    Rig {
        fake,
        agent,
        danger,
        echo,
    }
}

fn sid(s: &str) -> SessionId {
    SessionId::new(s).unwrap()
}

fn spec(session: &str, max_turns: u32) -> RunSpec {
    RunSpec {
        session: sid(session),
        task: "do it".into(),
        model: model(),
        effort: Some(aos_core::Effort::Low),
        workdir: "/w".into(),
        max_turns,
        max_output_tokens: 1000,
    }
}

async fn events(log: &MemoryEventLog, session: &str) -> Vec<Event> {
    log.read(&sid(session), 0).await.unwrap()
}

fn ev(seq: u64, kind: EventKind) -> Event {
    Event {
        session: sid("h"),
        seq,
        at_unix_ms: 0,
        node: None,
        kind,
    }
}

/// Hand-built log: one assistant message with calls `danger` (d1) and `echo` (e1).
fn hand_log(extra: Vec<EventKind>) -> Vec<Event> {
    let msg = ChatMessage {
        role: Role::Assistant,
        parts: vec![call("d1", "danger"), call("e1", "echo")],
    };
    let mut kinds = vec![
        EventKind::SessionStarted {
            task: "do it".into(),
            model: model(),
            effort: None,
            workdir: "/w".into(),
            tools: vec!["echo".into(), "danger".into()],
            max_output_tokens: 1000,
        },
        EventKind::RunStarted {
            max_turns: 5,
            resumed: false,
        },
        EventKind::ModelResponded {
            turn: 1,
            message: serde_json::to_value(&msg).unwrap(),
            stop: "tool_use".into(),
            spend: Spend::default(),
            cost_known: true,
        },
    ];
    kinds.extend(extra);
    kinds
        .into_iter()
        .enumerate()
        .map(|(i, k)| ev(i as u64, k))
        .collect()
}

fn started(id: &str, name: &str) -> EventKind {
    EventKind::ToolStarted {
        call_id: id.into(),
        name: name.into(),
        input: json!({"x": 1}),
    }
}

#[tokio::test]
async fn resume_after_turn_limit_completes() {
    let log = Arc::new(MemoryEventLog::default());
    let a = rig_with(&log, Arc::new(DenyAll), false);
    a.fake
        .push(Ok(resp(vec![call("c1", "echo")], StopReason::ToolUse)));
    let out = a.agent.start(spec("s", 1), &|_: &Event| {}).await.unwrap();
    assert_eq!(out.reason, RunEndReason::TurnLimit);

    let b = rig_with(&log, Arc::new(DenyAll), false);
    b.fake
        .push(Ok(resp(vec![text("done")], StopReason::EndTurn)));
    let out = b.agent.resume(&sid("s"), 3, &|_: &Event| {}).await.unwrap();
    assert_eq!(out.reason, RunEndReason::Completed);
    assert_eq!(out.turns, 2);
    assert_eq!(out.spend.cost, MicroUsd(14));
    assert_eq!(out.final_text.as_deref(), Some("done"));
    let evs = events(&log, "s").await;
    for (i, e) in evs.iter().enumerate() {
        assert_eq!(e.seq, i as u64);
    }
    assert!(evs.iter().any(|e| matches!(
        e.kind,
        EventKind::RunStarted {
            max_turns: 3,
            resumed: true
        }
    )));
}

#[tokio::test]
async fn resumed_request_equals_live_next_request() {
    let live_log = Arc::new(MemoryEventLog::default());
    let live = rig_with(&live_log, Arc::new(DenyAll), false);
    live.fake
        .push(Ok(resp(vec![call("c1", "echo")], StopReason::ToolUse)));
    live.fake
        .push(Ok(resp(vec![text("done")], StopReason::EndTurn)));
    live.agent
        .start(spec("s", 5), &|_: &Event| {})
        .await
        .unwrap();
    let live_req = live.fake.requests()[1].clone();

    let log = Arc::new(MemoryEventLog::default());
    let a = rig_with(&log, Arc::new(DenyAll), false);
    a.fake
        .push(Ok(resp(vec![call("c1", "echo")], StopReason::ToolUse)));
    a.agent.start(spec("s", 1), &|_: &Event| {}).await.unwrap();
    let projected = project(&events(&log, "s").await).unwrap();

    let b = rig_with(&log, Arc::new(DenyAll), false);
    b.fake
        .push(Ok(resp(vec![text("done")], StopReason::EndTurn)));
    b.agent.resume(&sid("s"), 3, &|_: &Event| {}).await.unwrap();
    let req = b.fake.requests()[0].clone();
    assert_eq!(req.messages, live_req.messages);
    assert_eq!(req.messages, projected.messages);
    assert_eq!(req.tools, live_req.tools);
    assert_eq!(req.system, live_req.system);
    assert_eq!(req.cache, live_req.cache);
    assert_eq!(req.model, live_req.model);
    assert_eq!(req.effort, live_req.effort);
    assert_eq!(req.max_output_tokens, live_req.max_output_tokens);
}

#[tokio::test]
async fn resume_never_reexecutes_started_call() {
    let log = Arc::new(MemoryEventLog::default());
    log.append(hand_log(vec![started("d1", "danger")]))
        .await
        .unwrap();
    let r = rig_with(&log, Arc::new(Approve), false);
    r.fake.push(Ok(resp(vec![text("ok")], StopReason::EndTurn)));
    let out = r.agent.resume(&sid("h"), 3, &|_: &Event| {}).await.unwrap();
    assert_eq!(out.reason, RunEndReason::Completed);
    assert_eq!(r.danger.load(Ordering::SeqCst), 0);
    assert_eq!(r.echo.load(Ordering::SeqCst), 1);
    let evs = log.read(&sid("h"), 0).await.unwrap();
    let fin: Vec<_> = evs
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::ToolFinished {
                call_id,
                content,
                is_error,
            } => Some((call_id.clone(), content.clone(), *is_error)),
            _ => None,
        })
        .collect();
    assert_eq!(fin.len(), 2);
    assert_eq!(fin[0].0, "d1");
    assert!(fin[0].1.starts_with("interrupted before completion"));
    assert!(fin[0].2);
    assert_eq!(fin[1].0, "e1");
    let starts = evs
        .iter()
        .filter(|e| matches!(&e.kind, EventKind::ToolStarted { call_id, .. } if call_id == "d1"))
        .count();
    assert_eq!(starts, 1);
}

#[tokio::test]
async fn resume_runs_unstarted_calls() {
    let log = Arc::new(MemoryEventLog::default());
    log.append(hand_log(vec![])).await.unwrap();
    let r = rig_with(&log, Arc::new(Approve), false);
    r.fake.push(Ok(resp(vec![text("ok")], StopReason::EndTurn)));
    r.agent.resume(&sid("h"), 3, &|_: &Event| {}).await.unwrap();
    assert_eq!(r.danger.load(Ordering::SeqCst), 1);
    assert_eq!(r.echo.load(Ordering::SeqCst), 1);
    let evs = log.read(&sid("h"), 0).await.unwrap();
    let names: Vec<String> = evs
        .iter()
        .skip(4)
        .map(|e| {
            serde_json::to_value(&e.kind).unwrap()["type"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    assert_eq!(
        names,
        [
            "tool_started",
            "tool_approval",
            "tool_finished",
            "tool_started",
            "tool_finished",
            "model_responded",
            "run_ended"
        ]
    );
}

#[tokio::test]
async fn resume_refuses_completed_session() {
    let log = Arc::new(MemoryEventLog::default());
    let a = rig_with(&log, Arc::new(DenyAll), false);
    a.fake
        .push(Ok(resp(vec![text("done")], StopReason::EndTurn)));
    a.agent.start(spec("s", 2), &|_: &Event| {}).await.unwrap();
    let before = events(&log, "s").await.len();
    let b = rig_with(&log, Arc::new(DenyAll), false);
    let err = b
        .agent
        .resume(&sid("s"), 2, &|_: &Event| {})
        .await
        .unwrap_err();
    assert!(matches!(err, Error::AlreadyCompleted(_)));
    assert_eq!(events(&log, "s").await.len(), before);
    let err = b
        .agent
        .resume(&sid("nope"), 2, &|_: &Event| {})
        .await
        .unwrap_err();
    assert!(matches!(err, Error::SessionNotFound(_)));
}

#[tokio::test]
async fn resume_refuses_changed_tool_set() {
    let log = Arc::new(MemoryEventLog::default());
    let a = rig_with(&log, Arc::new(DenyAll), false);
    a.fake
        .push(Ok(resp(vec![call("c1", "echo")], StopReason::ToolUse)));
    a.agent.start(spec("s", 1), &|_: &Event| {}).await.unwrap();
    let before = events(&log, "s").await.len();
    let b = rig_with(&log, Arc::new(DenyAll), true);
    let err = b
        .agent
        .resume(&sid("s"), 2, &|_: &Event| {})
        .await
        .unwrap_err();
    assert!(matches!(err, Error::ConfigMismatch("tool set")));
    assert_eq!(events(&log, "s").await.len(), before);
    assert!(b.fake.requests().is_empty());
}
