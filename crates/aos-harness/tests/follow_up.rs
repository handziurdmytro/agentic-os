#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use aos_core::{
    BoxFuture, Event, EventKind, MicroUsd, ModelRef, ProviderId, RunEndReason, SessionId,
};
use aos_harness::approval::DenyAll;
use aos_harness::state::user_text_message;
use aos_harness::{AgentLoop, Error, RunSpec};
use aos_model::fake::FakeProvider;
use aos_model::{ChatResponse, Cost, ModelCapabilities, Part, Role, StopReason, Usage};
use aos_store::{EventLog, MemoryEventLog};
use aos_tools::{Risk, Tool, ToolContext, ToolOutput, ToolSet, ToolSpec};
use serde_json::json;

struct Echo;

impl Tool for Echo {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "echo".into(),
            description: "test tool".into(),
            input_schema: json!({"type": "object"}),
            risk: Risk::Reversible,
            strict: true,
        }
    }
    fn execute<'a>(
        &'a self,
        _ctx: &'a ToolContext,
        input: serde_json::Value,
    ) -> BoxFuture<'a, aos_tools::Result<ToolOutput>> {
        Box::pin(async move {
            Ok(ToolOutput {
                content: format!("ran {input}"),
                is_error: false,
                shell: None,
            })
        })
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

fn resp(parts: Vec<Part>, stop: StopReason) -> aos_model::Result<ChatResponse> {
    Ok(ChatResponse {
        model: model(),
        parts,
        stop,
        usage: Usage::default(),
        cost: Cost::Priced(MicroUsd(3)),
    })
}

fn text(t: &str) -> Part {
    Part::Text { text: t.into() }
}

fn call(id: &str) -> Part {
    Part::ToolCall {
        id: id.into(),
        name: "echo".into(),
        input: json!({"x": 1}),
    }
}

fn rig(log: &Arc<MemoryEventLog>) -> (Arc<FakeProvider>, AgentLoop) {
    let fake =
        Arc::new(FakeProvider::new(ProviderId::new("test").unwrap(), 1).with_model("m", caps()));
    let tools = ToolSet::new(vec![Arc::new(Echo) as Arc<dyn Tool>]).unwrap();
    let ctx: ToolContext = serde_json::from_value(json!({"sandbox": "sb", "root": "/w"})).unwrap();
    let provider: Arc<dyn aos_model::ModelProvider> = fake.clone();
    let events: Arc<dyn EventLog> = log.clone();
    let agent = AgentLoop::new(provider, events, tools, Arc::new(DenyAll), ctx);
    (fake, agent)
}

fn sid() -> SessionId {
    SessionId::new("s").unwrap()
}

fn spec(max_turns: u32) -> RunSpec {
    RunSpec {
        session: sid(),
        task: "do it".into(),
        model: model(),
        effort: None,
        workdir: "/w".into(),
        max_turns,
        max_output_tokens: 1000,
    }
}

#[tokio::test]
async fn completed_session_continues() {
    let log = Arc::new(MemoryEventLog::default());
    let (fake, agent) = rig(&log);
    fake.push(resp(vec![call("c1")], StopReason::ToolUse));
    fake.push(resp(vec![text("first")], StopReason::EndTurn));
    let out = agent.start(spec(5), &|_: &Event| {}).await.unwrap();
    assert_eq!(out.reason, RunEndReason::Completed);
    let first = fake.requests().last().unwrap().messages.clone();

    let err = agent.resume(&sid(), 5, &|_: &Event| {}).await.unwrap_err();
    assert!(matches!(err, Error::AlreadyCompleted(_)));

    fake.push(resp(vec![text("second")], StopReason::EndTurn));
    let out = agent
        .continue_with(&sid(), "now more".into(), 5, &|_: &Event| {})
        .await
        .unwrap();
    assert_eq!(out.reason, RunEndReason::Completed);
    assert_eq!(out.final_text.as_deref(), Some("second"));
    assert_eq!(out.turns, 3);

    let sent = fake.requests().last().unwrap().messages.clone();
    assert_eq!(sent.len(), first.len() + 2);
    assert_eq!(&sent[..first.len()], &first[..]);
    assert_eq!(sent[first.len()].role, Role::Assistant);
    assert_eq!(sent.last().unwrap(), &user_text_message("now more"));

    let events = log.read(&sid(), 0).await.unwrap();
    let ends = events
        .iter()
        .filter(|e| {
            matches!(
                e.kind,
                EventKind::RunEnded {
                    reason: RunEndReason::Completed,
                    ..
                }
            )
        })
        .count();
    assert_eq!(ends, 2);
    let pos = events
        .iter()
        .position(|e| matches!(e.kind, EventKind::UserMessage { .. }))
        .unwrap();
    assert!(matches!(
        events[pos + 1].kind,
        EventKind::RunStarted { resumed: true, .. }
    ));
}

#[tokio::test]
async fn refused_while_calls_pending() {
    let log = Arc::new(MemoryEventLog::default());
    let (_fake, agent) = rig(&log);
    let msg = aos_model::ChatMessage {
        role: Role::Assistant,
        parts: vec![call("c1")],
    };
    let kinds = vec![
        EventKind::SessionStarted {
            task: "do it".into(),
            model: model(),
            effort: None,
            workdir: "/w".into(),
            tools: vec!["echo".into()],
            max_output_tokens: 1000,
        },
        EventKind::ModelResponded {
            turn: 1,
            message: serde_json::to_value(&msg).unwrap(),
            stop: "tool_use".into(),
            spend: aos_core::Spend::default(),
            cost_known: true,
        },
    ];
    let events: Vec<Event> = kinds
        .into_iter()
        .enumerate()
        .map(|(i, kind)| Event {
            session: sid(),
            seq: i as u64,
            at_unix_ms: 0,
            node: None,
            kind,
        })
        .collect();
    log.append(events).await.unwrap();
    let before = log.read(&sid(), 0).await.unwrap().len();
    let err = agent
        .continue_with(&sid(), "hi".into(), 5, &|_: &Event| {})
        .await
        .unwrap_err();
    assert!(matches!(err, Error::CannotContinue(_)));
    assert_eq!(log.read(&sid(), 0).await.unwrap().len(), before);
}

#[tokio::test]
async fn empty_text_refused() {
    let log = Arc::new(MemoryEventLog::default());
    let (fake, agent) = rig(&log);
    fake.push(resp(vec![text("done")], StopReason::EndTurn));
    agent.start(spec(5), &|_: &Event| {}).await.unwrap();
    let err = agent
        .continue_with(&sid(), "  ".into(), 5, &|_: &Event| {})
        .await
        .unwrap_err();
    assert!(matches!(err, Error::CannotContinue(_)));
    let err = agent
        .continue_with(
            &SessionId::new("nope").unwrap(),
            "hi".into(),
            5,
            &|_: &Event| {},
        )
        .await
        .unwrap_err();
    assert!(matches!(err, Error::SessionNotFound(_)));
}
