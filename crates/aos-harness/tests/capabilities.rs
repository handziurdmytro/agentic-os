#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};

use aos_core::{
    BoxFuture, Capability, CapabilitySet, Effort, Event, EventKind, ModelRef, ProviderId,
    RunEndReason, SessionId,
};
use aos_harness::approval::{ApprovalRequest, Approver};
use aos_harness::{AgentLoop, Checkpointer, RunSpec};
use aos_model::fake::FakeProvider;
use aos_model::{ChatResponse, Cost, ModelCapabilities, Part, Role, StopReason, Usage};
use aos_sandbox::{Confinement, LocalSandbox, Sandbox, SandboxSpec};
use aos_store::{EventLog, MemoryEventLog};
use aos_tools::bash::Bash;
use aos_tools::fs::{ReadFile, WriteFile};
use aos_tools::{ReadTracker, Risk, ToolContext, ToolSet};
use serde_json::{Value, json};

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

fn model_caps() -> ModelCapabilities {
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

fn calls(list: &[(&str, Value)]) -> ChatResponse {
    resp(
        list.iter()
            .enumerate()
            .map(|(i, (name, input))| Part::ToolCall {
                id: format!("c{i}"),
                name: (*name).into(),
                input: input.clone(),
            })
            .collect(),
        StopReason::ToolUse,
    )
}

fn write(path: &str) -> (&'static str, Value) {
    ("write_file", json!({"path": path, "content": "x\n"}))
}

fn bash(command: &str) -> (&'static str, Value) {
    ("bash", json!({"command": command}))
}

fn done() -> ChatResponse {
    resp(
        vec![Part::Text {
            text: "done".into(),
        }],
        StopReason::EndTurn,
    )
}

fn scope(globs: &[&str]) -> CapabilitySet {
    CapabilitySet(
        globs
            .iter()
            .map(|g| Capability::Write {
                glob: (*g).to_owned(),
            })
            .collect(),
    )
}

struct Rig {
    dir: tempfile::TempDir,
    fake: Arc<FakeProvider>,
    log: Arc<MemoryEventLog>,
    approver: Arc<Recorded>,
    checkpoints: Arc<Counter>,
    agent: AgentLoop,
}

async fn rig_on(
    dir: tempfile::TempDir,
    log: Arc<MemoryEventLog>,
    answer: bool,
    caps: Option<CapabilitySet>,
    responses: Vec<ChatResponse>,
) -> Rig {
    rig_bash(dir, log, answer, caps, responses, false).await
}

async fn rig_bash(
    dir: tempfile::TempDir,
    log: Arc<MemoryEventLog>,
    answer: bool,
    caps: Option<CapabilitySet>,
    responses: Vec<ChatResponse>,
    confined: bool,
) -> Rig {
    let root = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(root.join("src")).unwrap();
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
    let fake = Arc::new(FakeProvider::new(pid(), 1).with_model("m", model_caps()));
    for r in responses {
        fake.push(Ok(r));
    }
    let approver = Arc::new(Recorded {
        answer,
        seen: Mutex::new(Vec::new()),
    });
    let tracker = Arc::new(ReadTracker::new());
    let tools = ToolSet::new(vec![
        Arc::new(ReadFile::new(tracker.clone())),
        Arc::new(WriteFile::new(tracker)),
        Arc::new(Bash::new(sandbox, confined, 10, 10).with_allow(vec!["printf".into()])),
    ])
    .unwrap();
    let ctx = ToolContext {
        sandbox: id,
        root,
        caps: None,
    };
    let provider: Arc<dyn aos_model::ModelProvider> = fake.clone();
    let events: Arc<dyn EventLog> = log.clone();
    let approve: Arc<dyn Approver> = approver.clone();
    let checkpoints = Arc::new(Counter::default());
    let agent = AgentLoop::new(provider, events, tools, approve, ctx)
        .with_checkpointer(checkpoints.clone());
    let agent = match caps {
        Some(c) => agent.with_capabilities(c),
        None => agent,
    };
    Rig {
        dir,
        fake,
        log,
        approver,
        checkpoints,
        agent,
    }
}

async fn rig(answer: bool, caps: Option<CapabilitySet>, responses: Vec<ChatResponse>) -> Rig {
    rig_on(
        tempfile::tempdir().unwrap(),
        Arc::new(MemoryEventLog::default()),
        answer,
        caps,
        responses,
    )
    .await
}

fn spec(r: &Rig, max_turns: u32) -> RunSpec {
    RunSpec {
        session: SessionId::new("s").unwrap(),
        task: "t".into(),
        model: model(),
        effort: Some(Effort::Low),
        workdir: r.dir.path().display().to_string(),
        max_turns,
        max_output_tokens: 1000,
    }
}

async fn run(r: &Rig) -> Vec<Event> {
    r.agent.start(spec(r, 5), &|_| {}).await.unwrap();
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

fn exists(r: &Rig, rel: &str) -> bool {
    r.dir.path().join(rel).exists()
}

#[tokio::test]
async fn write_outside_scope_is_denied_and_logged() {
    let r = rig(
        true,
        Some(scope(&["src/a.rs"])),
        vec![calls(&[write("src/b.rs")]), done()],
    )
    .await;
    let evs = run(&r).await;
    let n = names(&evs);
    let start = n.iter().position(|k| k == "tool_started").unwrap();
    assert_eq!(
        n[start..start + 4],
        [
            "tool_started",
            "capability_denied",
            "tool_finished",
            "model_responded"
        ]
    );
    let EventKind::CapabilityDenied {
        call_id,
        tool,
        reason,
    } = &evs[start + 1].kind
    else {
        panic!("expected capability_denied");
    };
    assert_eq!(call_id, "c0");
    assert_eq!(tool, "write_file");
    let expected = "outside this node's write scope: src/b.rs; allowed: src/a.rs";
    assert_eq!(reason, expected);
    assert_eq!(finished(&evs), [(expected.to_owned(), true)]);
    assert!(!exists(&r, "src/b.rs"));
    assert!(r.approver.seen.lock().unwrap().is_empty());
    assert_eq!(*r.checkpoints.0.lock().unwrap(), 1);
}

#[tokio::test]
async fn write_inside_scope_runs() {
    let r = rig(
        false,
        Some(scope(&["src/*.rs"])),
        vec![calls(&[write("src/a.rs")]), done()],
    )
    .await;
    let evs = run(&r).await;
    assert!(!names(&evs).contains(&"capability_denied".to_owned()));
    assert!(!finished(&evs)[0].1);
    assert!(exists(&r, "src/a.rs"));
    assert!(r.approver.seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn bash_outside_scope_goes_to_the_approver() {
    let r = rig(
        false,
        Some(scope(&["src/a.rs"])),
        vec![
            calls(&[
                bash("echo x > src/a.rs"),
                bash("echo x > src/b.rs"),
                bash("printf x"),
                bash("ls src"),
            ]),
            done(),
        ],
    )
    .await;
    let evs = run(&r).await;
    assert!(!names(&evs).contains(&"capability_denied".to_owned()));
    assert!(exists(&r, "src/a.rs"));
    assert!(!exists(&r, "src/b.rs"));
    let seen = r.approver.seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].call_id, "c1");
    assert_eq!(seen[0].risk, Risk::Irreversible);
    assert_eq!(
        seen[0].reason,
        "outside this node's write scope: src/b.rs; allowed: src/a.rs"
    );
    assert_eq!(seen[1].call_id, "c2");
    assert_eq!(seen[1].risk, Risk::Irreversible);
    assert!(
        seen[1].reason.contains("write targets unknown"),
        "{}",
        seen[1].reason
    );
    let approvals: Vec<bool> = evs
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::ToolApproval { approved, .. } => Some(*approved),
            _ => None,
        })
        .collect();
    assert_eq!(approvals, [false, false]);
    let results = finished(&evs);
    assert!(!results[0].1);
    assert!(results[1].1 && results[2].1);
    assert!(!results[3].1);
}

#[tokio::test]
async fn no_capabilities_keep_the_old_behaviour() {
    for caps in [None, Some(CapabilitySet::default())] {
        let r = rig(
            false,
            caps,
            vec![
                calls(&[write("src/b.rs"), bash("echo x > other.txt")]),
                done(),
            ],
        )
        .await;
        let evs = run(&r).await;
        assert!(!names(&evs).contains(&"capability_denied".to_owned()));
        assert!(exists(&r, "src/b.rs"));
        assert!(exists(&r, "other.txt"));
        assert!(r.approver.seen.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn resume_over_a_log_with_a_capability_denial_works() {
    let first = rig(
        true,
        Some(scope(&["src/a.rs"])),
        vec![calls(&[write("src/b.rs")])],
    )
    .await;
    let out = first.agent.start(spec(&first, 1), &|_| {}).await.unwrap();
    assert_eq!(out.reason, RunEndReason::TurnLimit);
    let Rig { dir, log, .. } = first;
    let second = rig_on(dir, log, true, Some(scope(&["src/a.rs"])), vec![done()]).await;
    let out = second
        .agent
        .resume(&SessionId::new("s").unwrap(), 3, &|_| {})
        .await
        .unwrap();
    assert_eq!(out.reason, RunEndReason::Completed);
    let requests = second.fake.requests();
    assert_eq!(requests.len(), 1);
    let last = requests[0].messages.last().unwrap();
    assert_eq!(last.role, Role::User);
    assert_eq!(
        last.parts,
        [Part::ToolResult {
            call_id: "c0".into(),
            content: vec![Part::Text {
                text: "outside this node's write scope: src/b.rs; allowed: src/a.rs".into()
            }],
            is_error: true,
        }]
    );
    let evs = second
        .log
        .read(&SessionId::new("s").unwrap(), 0)
        .await
        .unwrap();
    assert_eq!(
        names(&evs)
            .iter()
            .filter(|k| *k == "capability_denied")
            .count(),
        1
    );
}

#[tokio::test]
async fn confined_bash_outside_scope_runs_without_the_approver() {
    let r = rig_bash(
        tempfile::tempdir().unwrap(),
        Arc::new(MemoryEventLog::default()),
        false,
        Some(scope(&["src/a.rs"])),
        vec![
            calls(&[bash("echo x > src/b.rs"), bash("printf y > c.txt")]),
            done(),
        ],
        true,
    )
    .await;
    let evs = run(&r).await;
    assert!(!names(&evs).contains(&"capability_denied".to_owned()));
    assert!(!names(&evs).contains(&"tool_approval".to_owned()));
    assert!(r.approver.seen.lock().unwrap().is_empty());
    assert!(exists(&r, "src/b.rs"));
    assert!(exists(&r, "c.txt"));
    assert!(finished(&evs).iter().all(|(_, is_error)| !is_error));
}

#[tokio::test]
async fn file_writes_are_still_denied_next_to_confined_bash() {
    let r = rig_bash(
        tempfile::tempdir().unwrap(),
        Arc::new(MemoryEventLog::default()),
        true,
        Some(scope(&["src/a.rs"])),
        vec![calls(&[write("src/b.rs")]), done()],
        true,
    )
    .await;
    let evs = run(&r).await;
    assert!(names(&evs).contains(&"capability_denied".to_owned()));
    assert!(!exists(&r, "src/b.rs"));
}
