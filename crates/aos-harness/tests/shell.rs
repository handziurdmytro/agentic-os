#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};

use aos_core::{BoxFuture, Effort, Event, EventKind, ModelRef, ProviderId, SessionId};
use aos_harness::approval::{ApprovalRequest, Approver};
use aos_harness::{AgentLoop, Checkpointer, RunSpec};
use aos_model::fake::FakeProvider;
use aos_model::{ChatResponse, Cost, ModelCapabilities, Part, StopReason, Usage};
use aos_sandbox::{Confinement, LocalSandbox, Sandbox, SandboxSpec};
use aos_store::{EventLog, MemoryEventLog};
use aos_tools::bash::Bash;
use aos_tools::{Risk, ToolContext, ToolSet};
use serde_json::json;

struct Recorded {
    answer: bool,
    seen: Mutex<Vec<ApprovalRequest>>,
}

impl Approver for Recorded {
    fn approve<'a>(&'a self, req: &'a ApprovalRequest) -> BoxFuture<'a, bool> {
        self.seen.lock().unwrap().push(req.clone());
        let v = self.answer;
        Box::pin(async move { v })
    }
}

#[derive(Default)]
struct Counter(Mutex<usize>);

impl Checkpointer for Counter {
    fn snapshot(&self) -> BoxFuture<'_, aos_harness::Result<String>> {
        Box::pin(async move {
            let mut n = self.0.lock().unwrap();
            *n += 1;
            Ok(format!("{:040x}", *n))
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

fn bash_calls(commands: &[&str]) -> ChatResponse {
    resp(
        commands
            .iter()
            .enumerate()
            .map(|(i, c)| Part::ToolCall {
                id: format!("c{i}"),
                name: "bash".into(),
                input: json!({"command": c}),
            })
            .collect(),
        StopReason::ToolUse,
    )
}

fn done() -> ChatResponse {
    resp(
        vec![Part::Text {
            text: "done".into(),
        }],
        StopReason::EndTurn,
    )
}

struct Rig {
    dir: tempfile::TempDir,
    log: Arc<MemoryEventLog>,
    approver: Arc<Recorded>,
    agent: AgentLoop,
}

async fn rig(answer: bool, responses: Vec<ChatResponse>) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let sandbox = Arc::new(LocalSandbox::default());
    let id = sandbox
        .create(SandboxSpec {
            repo: root.clone(),
            base_rev: None,
            confinement: Confinement::None,
            network: false,
            max_memory_bytes: None,
            worktree: None,
        })
        .await
        .unwrap();
    let fake = Arc::new(FakeProvider::new(pid(), 1).with_model("m", caps()));
    for r in responses {
        fake.push(Ok(r));
    }
    let log = Arc::new(MemoryEventLog::default());
    let approver = Arc::new(Recorded {
        answer,
        seen: Mutex::new(Vec::new()),
    });
    let tools = ToolSet::new(vec![Arc::new(Bash::new(sandbox, false, 10, 10))]).unwrap();
    let ctx = ToolContext {
        sandbox: id,
        root,
        caps: None,
    };
    let provider: Arc<dyn aos_model::ModelProvider> = fake;
    let events: Arc<dyn EventLog> = log.clone();
    let approve: Arc<dyn Approver> = approver.clone();
    let agent = AgentLoop::new(provider, events, tools, approve, ctx)
        .with_checkpointer(Arc::new(Counter::default()));
    Rig {
        dir,
        log,
        approver,
        agent,
    }
}

async fn run(r: &Rig) -> Vec<Event> {
    let spec = RunSpec {
        session: SessionId::new("s").unwrap(),
        task: "t".into(),
        model: model(),
        effort: Some(Effort::Low),
        workdir: r.dir.path().display().to_string(),
        max_turns: 5,
        max_output_tokens: 1000,
    };
    r.agent.start(spec, &|_| {}).await.unwrap();
    r.log.read(&SessionId::new("s").unwrap(), 0).await.unwrap()
}

fn names(evs: &[Event]) -> Vec<String> {
    evs.iter()
        .map(|e| {
            serde_json::to_value(&e.kind).unwrap()["type"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect()
}

#[tokio::test]
async fn bash_call_logs_shell_executed_before_finished() {
    let r = rig(true, vec![bash_calls(&["echo hello; exit 3"]), done()]).await;
    let evs = run(&r).await;
    let n = names(&evs);
    let start = n.iter().position(|k| k == "tool_started").unwrap();
    assert_eq!(
        n[start..start + 5],
        [
            "tool_started",
            "tool_approval",
            "shell_executed",
            "tool_finished",
            "checkpoint"
        ]
    );
    let EventKind::ShellExecuted { call_id, record } = &evs[start + 2].kind else {
        panic!("expected shell_executed");
    };
    assert_eq!(call_id, "c0");
    assert_eq!(record.command, "echo hello; exit 3");
    assert_eq!(record.exit_code, Some(3));
    assert_eq!(record.stdout, "hello\n");
    assert!(!record.timed_out);
    assert_eq!(record.risk, "irreversible");
    assert!(record.reason.contains("exit"));
    let EventKind::ToolFinished { content, .. } = &evs[start + 3].kind else {
        panic!("expected tool_finished");
    };
    assert!(content.starts_with("exit code: 3"));
}

#[tokio::test]
async fn reversible_command_runs_without_approval() {
    let r = rig(
        false,
        vec![bash_calls(&["echo hi > a.txt", "curl x"]), done()],
    )
    .await;
    let evs = run(&r).await;
    let n = names(&evs);
    let start = n.iter().position(|k| k == "tool_started").unwrap();
    assert_eq!(
        n[start..start + 8],
        [
            "tool_started",
            "shell_executed",
            "tool_finished",
            "checkpoint",
            "tool_started",
            "tool_approval",
            "tool_finished",
            "model_responded"
        ]
    );
    assert_eq!(
        std::fs::read_to_string(r.dir.path().join("a.txt")).unwrap(),
        "hi\n"
    );
    let seen = r.approver.seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].risk, Risk::Irreversible);
    assert_eq!(seen[0].reason, "not in the reversible list: curl");
}
