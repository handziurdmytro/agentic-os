#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aos_core::{
    BoxFuture, Effort, Event, EventKind, ModelRef, ProviderId, RunEndReason, SessionId,
};
use aos_harness::approval::{ApprovalRequest, Approver, DenyAll};
use aos_harness::{AgentLoop, Checkpointer, Error, RunSpec};
use aos_model::fake::FakeProvider;
use aos_model::{ChatResponse, Cost, ModelCapabilities, Part, StopReason, Usage};
use aos_store::{EventLog, MemoryEventLog};
use aos_tools::{Risk, Tool, ToolContext, ToolOutput, ToolSet, ToolSpec};
use serde_json::json;

struct Counted {
    name: &'static str,
    risk: Risk,
    count: Arc<AtomicUsize>,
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
            Ok(ToolOutput {
                content: format!("{} done", self.name),
                is_error: false,
                shell: None,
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

#[derive(Default)]
struct Recorder {
    commits: Mutex<Vec<String>>,
    fail_on: Option<usize>,
}

impl Checkpointer for Recorder {
    fn snapshot(&self) -> BoxFuture<'_, aos_harness::Result<String>> {
        Box::pin(async move {
            let mut commits = self.commits.lock().unwrap();
            if self.fail_on == Some(commits.len()) {
                return Err(Error::Checkpoint("disk full".into()));
            }
            let commit = format!("{:040x}", commits.len());
            commits.push(commit.clone());
            Ok(commit)
        })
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

fn done_text() -> ChatResponse {
    resp(
        vec![Part::Text {
            text: "done".into(),
        }],
        StopReason::EndTurn,
    )
}

struct Rig {
    fake: Arc<FakeProvider>,
    log: Arc<MemoryEventLog>,
    agent: AgentLoop,
    recorder: Arc<Recorder>,
    danger: Arc<AtomicUsize>,
}

fn rig(approver: Arc<dyn Approver>, recorder: Recorder) -> Rig {
    let fake = Arc::new(FakeProvider::new(pid(), 1).with_model("m", caps()));
    let log = Arc::new(MemoryEventLog::default());
    let danger = Arc::new(AtomicUsize::new(0));
    let other = Arc::new(AtomicUsize::new(0));
    let mk = |name, risk, count: &Arc<AtomicUsize>| {
        Arc::new(Counted {
            name,
            risk,
            count: Arc::clone(count),
        }) as Arc<dyn Tool>
    };
    let tools = ToolSet::new(vec![
        mk("echo", Risk::Reversible, &other),
        mk("read_only", Risk::ReadOnly, &other),
        mk("danger", Risk::Irreversible, &danger),
    ])
    .unwrap();
    let ctx: ToolContext = serde_json::from_value(json!({"sandbox": "sb", "root": "/w"})).unwrap();
    let recorder = Arc::new(recorder);
    let checkpointer: Arc<dyn Checkpointer> = recorder.clone();
    let provider: Arc<dyn aos_model::ModelProvider> = fake.clone();
    let events: Arc<dyn EventLog> = log.clone();
    let agent =
        AgentLoop::new(provider, events, tools, approver, ctx).with_checkpointer(checkpointer);
    Rig {
        fake,
        log,
        agent,
        recorder,
        danger,
    }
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

fn checkpoints(evs: &[Event]) -> Vec<(u64, String)> {
    evs.iter()
        .filter_map(|e| match &e.kind {
            EventKind::Checkpoint { after_seq, commit } => Some((*after_seq, commit.clone())),
            _ => None,
        })
        .collect()
}

fn assert_checkpoints_follow_their_event(evs: &[Event]) {
    for (i, e) in evs.iter().enumerate() {
        if let EventKind::Checkpoint { after_seq, .. } = e.kind {
            assert!(i > 0);
            assert_eq!(after_seq, evs[i - 1].seq, "checkpoint at seq {}", e.seq);
            assert!(matches!(
                evs[i - 1].kind,
                EventKind::RunStarted { .. } | EventKind::ToolFinished { .. }
            ));
        }
    }
}

#[tokio::test]
async fn checkpoint_after_run_started_and_mutating_tools() {
    let r = rig(Arc::new(Approve), Recorder::default());
    r.fake.push(Ok(resp(
        vec![call("c1", "echo"), call("c2", "danger")],
        StopReason::ToolUse,
    )));

    let out = r.agent.start(spec("s", 1), &|_: &Event| {}).await.unwrap();
    assert_eq!(out.reason, RunEndReason::TurnLimit);
    assert_eq!(r.danger.load(Ordering::SeqCst), 1);

    r.fake.push(Ok(done_text()));
    let out = r
        .agent
        .resume(&SessionId::new("s").unwrap(), 1, &|_: &Event| {})
        .await
        .unwrap();
    assert_eq!(out.reason, RunEndReason::Completed);

    let evs = events(&r, "s").await;
    assert_eq!(
        kind_names(&evs),
        [
            "session_started",
            "run_started",
            "checkpoint",
            "model_responded",
            "tool_started",
            "tool_finished",
            "checkpoint",
            "tool_started",
            "tool_approval",
            "tool_finished",
            "checkpoint",
            "run_ended",
            "run_started",
            "checkpoint",
            "model_responded",
            "run_ended",
        ]
    );
    assert_checkpoints_follow_their_event(&evs);
    let recorded = r.recorder.commits.lock().unwrap().clone();
    let logged: Vec<String> = checkpoints(&evs).into_iter().map(|(_, c)| c).collect();
    assert_eq!(logged, recorded);
    assert_eq!(logged.len(), 4);
}

#[tokio::test]
async fn no_checkpoint_after_read_only_or_denied_tool() {
    let r = rig(Arc::new(DenyAll), Recorder::default());
    r.fake.push(Ok(resp(
        vec![
            call("c1", "read_only"),
            call("c2", "danger"),
            call("c3", "no_such_tool"),
        ],
        StopReason::ToolUse,
    )));
    r.fake.push(Ok(done_text()));

    let out = r.agent.start(spec("s", 5), &|_: &Event| {}).await.unwrap();

    assert_eq!(out.reason, RunEndReason::Completed);
    assert_eq!(r.danger.load(Ordering::SeqCst), 0);
    let evs = events(&r, "s").await;
    assert_eq!(checkpoints(&evs).len(), 1);
    assert_eq!(checkpoints(&evs)[0].0, 1);
    assert_checkpoints_follow_their_event(&evs);
}

#[tokio::test]
async fn checkpoint_failure_ends_run_with_error() {
    let r = rig(
        Arc::new(DenyAll),
        Recorder {
            fail_on: Some(0),
            ..Recorder::default()
        },
    );
    r.fake.push(Ok(done_text()));
    let err = r
        .agent
        .start(spec("first", 5), &|_: &Event| {})
        .await
        .unwrap_err();
    assert!(
        matches!(err, Error::Checkpoint(ref m) if m == "disk full"),
        "{err:?}"
    );
    assert!(r.fake.requests().is_empty());
    let evs = events(&r, "first").await;
    assert_eq!(
        kind_names(&evs),
        ["session_started", "run_started", "run_ended"]
    );
    assert_eq!(
        evs[2].kind,
        EventKind::RunEnded {
            reason: RunEndReason::Error,
            detail: Some("checkpoint failed: disk full".into())
        }
    );

    let r = rig(
        Arc::new(DenyAll),
        Recorder {
            fail_on: Some(1),
            ..Recorder::default()
        },
    );
    r.fake.push(Ok(resp(
        vec![call("c1", "echo"), call("c2", "echo")],
        StopReason::ToolUse,
    )));
    r.fake.push(Ok(done_text()));
    let err = r
        .agent
        .start(spec("second", 5), &|_: &Event| {})
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Checkpoint(_)), "{err:?}");
    assert_eq!(r.fake.requests().len(), 1);
    let evs = events(&r, "second").await;
    assert_eq!(
        kind_names(&evs),
        [
            "session_started",
            "run_started",
            "checkpoint",
            "model_responded",
            "tool_started",
            "tool_finished",
            "run_ended"
        ]
    );
    assert!(matches!(
        &evs[6].kind,
        EventKind::RunEnded { reason: RunEndReason::Error, detail: Some(d) } if d.starts_with("checkpoint failed: ")
    ));
}
