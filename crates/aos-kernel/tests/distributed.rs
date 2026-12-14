#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aos_bus::{Bus, BusConfig, InMemoryBus, JetStreamBus};
use aos_core::{
    BoxFuture, Event, EventKind, MicroUsd, ModelRef, ProviderId, RequestId, RunEndReason, SessionId,
};
use aos_harness::approval::DenyAll;
use aos_harness::{AgentLoop, CancelToken};
use aos_kernel::{
    ATTEMPTS_SUBJECT, AttemptEnv, AttemptJob, AttemptReport, AttemptRunner, BusRunner, KernelDeps,
    LocalKernel, LocalRunner, SolveOpts, SolveOutcome, SolveStatus, Subjects, WORKER_LOST, Worker,
    WorkerConfig, WorktreeDeps, results_subject,
};
use aos_model::{
    ChatRequest, ChatResponse, Cost, ModelCapabilities, ModelProvider, Part, SpendLedger,
    SpendLimit, StopReason, Usage,
};
use aos_planner::LlmPlanner;
use aos_router::PolicyRouter;
use aos_sandbox::{Confinement, LocalSandbox, Sandbox, SandboxSpec};
use aos_store::{EventLog, MemoryEventLog, PgEventLog};
use aos_tools::{Risk, Tool, ToolContext, ToolOutput, ToolSet, ToolSpec};
use aos_verify::CommandVerifier;
use serde_json::json;

fn pid() -> ProviderId {
    ProviderId::new("fake").unwrap()
}

fn caps() -> ModelCapabilities {
    ModelCapabilities {
        context_window: 1_000_000,
        max_output: 128_000,
        tool_use: true,
        effort: true,
        prompt_cache: true,
        advisor: true,
        structured_output: true,
        exact_token_count: false,
    }
}

fn reply(parts: Vec<Part>, stop: StopReason) -> ChatResponse {
    ChatResponse {
        model: ModelRef::new(pid(), "claude-haiku-5-5").unwrap(),
        parts,
        stop,
        usage: Usage::default(),
        cost: Cost::Priced(MicroUsd(0)),
    }
}

fn node_of(request: &ChatRequest) -> Option<String> {
    let first = request.messages.first()?;
    let text = first.parts.iter().find_map(|p| match p {
        Part::Text { text } => Some(text.clone()),
        _ => None,
    })?;
    let rest = text.split("\nNode ").nth(1)?;
    Some(rest.split(':').next()?.to_owned())
}

struct Scripted {
    id: ProviderId,
    plan: String,
    agent_calls: AtomicU32,
}

impl ModelProvider for Scripted {
    fn provider(&self) -> &ProviderId {
        &self.id
    }

    fn capabilities(&self, _model: &str) -> Option<ModelCapabilities> {
        Some(caps())
    }

    fn send(&self, request: ChatRequest) -> BoxFuture<'_, aos_model::Result<ChatResponse>> {
        Box::pin(async move {
            if request.tools.is_empty() {
                return Ok(reply(
                    vec![Part::Text {
                        text: self.plan.clone(),
                    }],
                    StopReason::EndTurn,
                ));
            }
            self.agent_calls.fetch_add(1, Ordering::SeqCst);
            if request.messages.len() == 1 {
                let node = node_of(&request).unwrap_or_default();
                return Ok(reply(
                    vec![Part::ToolCall {
                        id: format!("act-{node}"),
                        name: "act".into(),
                        input: json!({ "node": node }),
                    }],
                    StopReason::ToolUse,
                ));
            }
            Ok(reply(
                vec![Part::Text {
                    text: "done".into(),
                }],
                StopReason::EndTurn,
            ))
        })
    }

    fn count_tokens(&self, _request: ChatRequest) -> BoxFuture<'_, aos_model::Result<u64>> {
        Box::pin(async { Ok(0) })
    }

    fn worst_case_cost(
        &self,
        _model: &str,
        _input_tokens: u64,
        _max_output_tokens: u32,
        _advisor: Option<&str>,
    ) -> Option<MicroUsd> {
        None
    }
}

struct Charged {
    inner: Arc<Scripted>,
    ledger: Arc<SpendLedger>,
    worst: MicroUsd,
}

impl ModelProvider for Charged {
    fn provider(&self) -> &ProviderId {
        self.inner.provider()
    }

    fn capabilities(&self, model: &str) -> Option<ModelCapabilities> {
        self.inner.capabilities(model)
    }

    fn send(&self, request: ChatRequest) -> BoxFuture<'_, aos_model::Result<ChatResponse>> {
        Box::pin(async move {
            let reservation = self.ledger.reserve(self.worst)?;
            let resp = self.inner.send(request).await?;
            reservation.settle(MicroUsd(0));
            Ok(resp)
        })
    }

    fn count_tokens(&self, request: ChatRequest) -> BoxFuture<'_, aos_model::Result<u64>> {
        self.inner.count_tokens(request)
    }

    fn worst_case_cost(
        &self,
        model: &str,
        input_tokens: u64,
        max_output_tokens: u32,
        advisor: Option<&str>,
    ) -> Option<MicroUsd> {
        self.inner
            .worst_case_cost(model, input_tokens, max_output_tokens, advisor)
    }
}

#[derive(Default)]
struct Script {
    barrier: Option<Arc<tokio::sync::Barrier>>,
    hang_first: bool,
    skip_first: Option<String>,
    started: tokio::sync::Notify,
    total: AtomicU32,
    calls: Mutex<BTreeMap<String, u32>>,
    watch: Mutex<Option<Arc<SpendLedger>>>,
    seen_charged: Mutex<Vec<MicroUsd>>,
}

struct Act(Arc<Script>);

impl Tool for Act {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "act".into(),
            description: "does the node's work".into(),
            input_schema: json!({
                "type": "object", "additionalProperties": false,
                "properties": {"node": {"type": "string"}}, "required": ["node"]
            }),
            risk: Risk::Reversible,
            strict: true,
        }
    }

    fn risk_for(&self, _input: &serde_json::Value, _ctx: &ToolContext) -> (Risk, String) {
        (Risk::Reversible, aos_tools::SANDBOXED_REASON.to_owned())
    }

    fn execute<'a>(
        &'a self,
        ctx: &'a ToolContext,
        input: serde_json::Value,
    ) -> BoxFuture<'a, aos_tools::Result<ToolOutput>> {
        Box::pin(async move {
            let node = input["node"].as_str().unwrap().to_owned();
            let s = &self.0;
            let total = s.total.fetch_add(1, Ordering::SeqCst) + 1;
            let n = {
                let mut calls = s.calls.lock().unwrap();
                let n = calls.entry(node.clone()).or_default();
                *n += 1;
                *n
            };
            if let Some(l) = s.watch.lock().unwrap().as_ref() {
                s.seen_charged.lock().unwrap().push(l.charged());
            }
            if s.skip_first.as_deref() != Some(node.as_str()) || n > 1 {
                std::fs::write(ctx.root.join(format!("{node}.txt")), format!("{node}\n")).unwrap();
            }
            if let Some(b) = &s.barrier {
                b.wait().await;
            }
            if s.hang_first && total == 1 {
                s.started.notify_one();
                std::future::pending::<()>().await;
            }
            Ok(ToolOutput {
                content: "ok".into(),
                is_error: false,
                shell: None,
            })
        })
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn plan_node(id: &str, write: &[&str], verify: &str) -> serde_json::Value {
    json!({
        "id": id, "title": format!("node {id}"), "goal": "do it", "acceptance": ["done"],
        "verify": [verify], "complexity": 1, "risk": "low", "deps": [], "write": write
    })
}

struct Recording {
    inner: BusRunner,
    jobs: Mutex<Vec<AttemptJob>>,
}

impl AttemptRunner for Recording {
    fn run(&self, job: AttemptJob) -> BoxFuture<'_, aos_kernel::Result<AttemptReport>> {
        self.jobs.lock().unwrap().push(job.clone());
        self.inner.run(job)
    }

    fn finish<'a>(&'a self, request: &'a RequestId) -> BoxFuture<'a, ()> {
        self.inner.finish(request)
    }
}

struct Dist {
    repo: tempfile::TempDir,
    state: tempfile::TempDir,
    log: Arc<dyn EventLog>,
    bus: Arc<dyn Bus>,
    subjects: Subjects,
    ledger: Arc<SpendLedger>,
    provider: Arc<Scripted>,
    script: Arc<Script>,
    recording: Arc<Recording>,
    kernel: LocalKernel,
}

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

impl Dist {
    fn workdir(&self) -> PathBuf {
        self.repo.path().canonicalize().unwrap()
    }

    fn spec(&self) -> SandboxSpec {
        SandboxSpec {
            repo: self.workdir(),
            base_rev: None,
            confinement: Confinement::None,
            network: false,
            max_memory_bytes: None,
            worktree: None,
        }
    }

    fn runner(&self, name: &str, jobs: &str, worst: Option<MicroUsd>) -> LocalRunner {
        let sandbox = Arc::new(LocalSandbox::default());
        let script = self.script.clone();
        let provider = self.provider.clone();
        let log: Arc<dyn EventLog> = self.log.clone();
        let agents: aos_kernel::AgentFactory = Arc::new(move |env: &AttemptEnv<'_>| {
            let tools: Vec<Arc<dyn Tool>> = vec![Arc::new(Act(script.clone()))];
            let model: Arc<dyn ModelProvider> = match worst {
                Some(worst) => Arc::new(Charged {
                    inner: provider.clone(),
                    ledger: env.ledger.clone(),
                    worst,
                }),
                None => provider.clone(),
            };
            Ok(AgentLoop::new(
                model,
                log.clone(),
                ToolSet::new(tools).map_err(|e| e.to_string())?,
                Arc::new(DenyAll),
                ToolContext {
                    sandbox: env.sandbox.clone(),
                    root: env.root.to_path_buf(),
                    caps: None,
                },
            ))
        });
        LocalRunner::new(
            self.log.clone(),
            Arc::new(CommandVerifier::new(sandbox.clone())),
            agents,
            WorktreeDeps {
                sandbox,
                spec: self.spec(),
                dir: self.state.path().join(jobs),
            },
            Arc::new(SpendLedger::new(SpendLimit {
                cap: MicroUsd(5_000_000),
                max_requests_per_minute: 1000,
            })),
        )
        .named(name)
    }

    fn worker(&self, name: &str, jobs: &str, lease: Duration) -> Worker {
        self.worker_on(self.bus.clone(), name, jobs, lease)
    }

    fn worker_on(&self, bus: Arc<dyn Bus>, name: &str, jobs: &str, lease: Duration) -> Worker {
        Worker::new(
            bus,
            self.runner(name, jobs, None),
            WorkerConfig {
                lease,
                poll: ms(10),
                concurrency: 1,
                subjects: self.subjects.clone(),
            },
        )
    }

    fn spawn(&self, name: &str, jobs: &str, lease: Duration) -> tokio::task::JoinHandle<()> {
        self.spawn_on(self.bus.clone(), name, jobs, lease)
    }

    fn spawn_on(
        &self,
        bus: Arc<dyn Bus>,
        name: &str,
        jobs: &str,
        lease: Duration,
    ) -> tokio::task::JoinHandle<()> {
        let w = self.worker_on(bus, name, jobs, lease);
        tokio::spawn(async move { w.run(CancelToken::default()).await })
    }

    async fn solve(&self, request: &str) -> SolveOutcome {
        let mut opts = SolveOpts::new(RequestId::new(request).unwrap());
        opts.parallel = 2;
        opts.rust_gate = false;
        let workdir = self.workdir().to_string_lossy().into_owned();
        tokio::time::timeout(
            Duration::from_secs(60),
            self.kernel
                .solve("build the thing", &workdir, opts, &|_| {}),
        )
        .await
        .expect("the distributed solve hung")
        .unwrap()
    }

    async fn events(&self, session: &str) -> Vec<Event> {
        let session = SessionId::new(session).unwrap();
        self.log.read(&session, 0).await.unwrap()
    }
}

async fn dist(nodes: Vec<serde_json::Value>, script: Script) -> Dist {
    dist_on(
        nodes,
        script,
        Arc::new(MemoryEventLog::default()),
        Arc::new(InMemoryBus::new(BusConfig::default())),
        Subjects::default(),
    )
    .await
}

async fn dist_on(
    nodes: Vec<serde_json::Value>,
    script: Script,
    log: Arc<dyn EventLog>,
    bus: Arc<dyn Bus>,
    subjects: Subjects,
) -> Dist {
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q"]);
    std::fs::write(repo.path().join("README"), "base\n").unwrap();
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-q", "-m", "base"]);
    let state = tempfile::tempdir().unwrap();
    let provider = Arc::new(Scripted {
        id: pid(),
        plan: json!({ "nodes": nodes }).to_string(),
        agent_calls: AtomicU32::new(0),
    });
    let sandbox = Arc::new(LocalSandbox::default());
    let spec = SandboxSpec {
        repo: repo.path().to_path_buf(),
        base_rev: None,
        confinement: Confinement::None,
        network: false,
        max_memory_bytes: None,
        worktree: None,
    };
    let id = sandbox.create(spec.clone()).await.unwrap();
    let ledger = Arc::new(SpendLedger::new(SpendLimit {
        cap: MicroUsd(5_000_000),
        max_requests_per_minute: 1000,
    }));
    let script = Arc::new(script);
    *script.watch.lock().unwrap() = Some(ledger.clone());
    let recording = Arc::new(Recording {
        inner: BusRunner::new(bus.clone())
            .with_poll(ms(10))
            .with_subjects(subjects.clone()),
        jobs: Mutex::new(Vec::new()),
    });
    let planner_provider: Arc<dyn ModelProvider> = provider.clone();
    let kernel = LocalKernel::new(KernelDeps {
        planner: Arc::new(LlmPlanner::new(planner_provider).unwrap()),
        router: Arc::new(PolicyRouter::new(|_| true, |_, _| false)),
        verifier: Arc::new(CommandVerifier::new(sandbox.clone())),
        sandbox: id,
        log: log.clone(),
        ledger: ledger.clone(),
        provider: pid(),
        pricing: None,
        agents: Arc::new(|_: &AttemptEnv<'_>| Err("the coordinator runs no agent".to_owned())),
        context: None,
    })
    .with_worktrees(WorktreeDeps {
        sandbox,
        spec,
        dir: state.path().join("worktrees"),
    })
    .with_runner(recording.clone());
    Dist {
        repo,
        state,
        log,
        bus,
        subjects,
        ledger,
        provider,
        script,
        recording,
        kernel,
    }
}

fn reports(events: &[Event]) -> Vec<AttemptReport> {
    events
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::AttemptReported { report, .. } => {
                Some(serde_json::from_value(report.clone()).unwrap())
            }
            _ => None,
        })
        .collect()
}

fn recorded(events: &[Event]) -> Vec<(String, String, bool, String, bool)> {
    events
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::AttemptRecorded {
                session,
                model,
                passed,
                reason,
                interrupted,
                ..
            } => Some((
                session.to_string(),
                model.clone(),
                *passed,
                reason.clone(),
                *interrupted,
            )),
            _ => None,
        })
        .collect()
}

fn merged(events: &[Event]) -> Vec<(String, Vec<String>)> {
    let mut out: Vec<(String, Vec<String>)> = events
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::NodeMerged { files } => {
                Some((e.node.as_ref().unwrap().to_string(), files.clone()))
            }
            _ => None,
        })
        .collect();
    out.sort();
    out
}

fn left_in(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(requests) = std::fs::read_dir(dir) {
        for r in requests.flatten() {
            if let Ok(inner) = std::fs::read_dir(r.path()) {
                out.extend(inner.flatten().map(|e| e.path()));
            }
        }
    }
    out
}

#[tokio::test]
async fn coordinator_and_two_workers_solve_two_nodes_and_merge_both() {
    let d = dist(
        vec![
            plan_node("a", &["a.txt"], "test -f a.txt"),
            plan_node("b", &["b.txt"], "test -f b.txt"),
        ],
        Script {
            barrier: Some(Arc::new(tokio::sync::Barrier::new(2))),
            ..Script::default()
        },
    )
    .await;
    let w1 = d.spawn("w1", "jobs", Duration::from_secs(30));
    let w2 = d.spawn("w2", "jobs", Duration::from_secs(30));
    let out = d.solve("req-d1").await;
    w1.abort();
    w2.abort();
    assert_eq!(out.status, SolveStatus::Verified, "{out:?}");
    assert!(out.verified);
    let w = d.workdir();
    assert_eq!(std::fs::read_to_string(w.join("a.txt")).unwrap(), "a\n");
    assert_eq!(std::fs::read_to_string(w.join("b.txt")).unwrap(), "b\n");
    let events = d.events("req-d1").await;
    assert_eq!(
        merged(&events),
        [
            ("a".to_owned(), vec!["a.txt".to_owned()]),
            ("b".to_owned(), vec!["b.txt".to_owned()])
        ]
    );
    let mut workers: Vec<String> = Vec::new();
    for s in ["req-d1-a-1", "req-d1-b-1"] {
        let r = reports(&d.events(s).await);
        assert_eq!(r.len(), 1, "{s}");
        assert!(r[0].passed);
        workers.push(r[0].worker.clone());
    }
    workers.sort();
    assert_eq!(workers, ["w1", "w2"]);
    assert!(
        left_in(&d.state.path().join("jobs")).is_empty(),
        "{:?}",
        left_in(&d.state.path().join("jobs"))
    );
    assert_eq!(
        git(&w, &["worktree", "list", "--porcelain"])
            .matches("worktree ")
            .count(),
        1
    );
}

struct RetireTap {
    inner: InMemoryBus,
    retired: Mutex<Vec<String>>,
}

impl Bus for RetireTap {
    fn publish(&self, message: aos_bus::BusMessage) -> BoxFuture<'_, aos_bus::Result<()>> {
        self.inner.publish(message)
    }

    fn pull<'a>(
        &'a self,
        subject: &'a str,
        max: usize,
        lease: Duration,
    ) -> BoxFuture<'a, aos_bus::Result<Vec<aos_bus::Delivery>>> {
        self.inner.pull(subject, max, lease)
    }

    fn ack<'a>(&'a self, delivery_id: &'a str) -> BoxFuture<'a, aos_bus::Result<()>> {
        self.inner.ack(delivery_id)
    }

    fn nak<'a>(
        &'a self,
        delivery_id: &'a str,
        delay: Duration,
    ) -> BoxFuture<'a, aos_bus::Result<()>> {
        self.inner.nak(delivery_id, delay)
    }

    fn extend<'a>(&'a self, delivery_id: &'a str) -> BoxFuture<'a, aos_bus::Result<()>> {
        self.inner.extend(delivery_id)
    }

    fn retire<'a>(&'a self, subject: &'a str) -> BoxFuture<'a, aos_bus::Result<()>> {
        self.retired.lock().unwrap().push(subject.to_owned());
        self.inner.retire(subject)
    }
}

#[tokio::test]
async fn a_finished_request_retires_its_results_subject_and_leaves_no_snapshot_refs() {
    let tap = Arc::new(RetireTap {
        inner: InMemoryBus::new(BusConfig::default()),
        retired: Mutex::new(Vec::new()),
    });
    let d = dist_on(
        vec![plan_node("a", &["a.txt"], "test -f a.txt")],
        Script::default(),
        Arc::new(MemoryEventLog::default()),
        tap.clone(),
        Subjects::default(),
    )
    .await;
    let w1 = d.spawn("w1", "jobs", Duration::from_secs(30));
    let out = d.solve("req-d9").await;
    w1.abort();
    assert_eq!(out.status, SolveStatus::Verified, "{out:?}");
    assert_eq!(
        *tap.retired.lock().unwrap(),
        [results_subject(&RequestId::new("req-d9").unwrap())]
    );
    assert_eq!(git(&d.workdir(), &["for-each-ref", "refs/aos"]), "");
}

#[tokio::test]
async fn an_aborted_worker_is_woken_by_another_that_resumes_its_session() {
    let d = dist(
        vec![plan_node("a", &["a.txt"], "test -f a.txt")],
        Script {
            hang_first: true,
            ..Script::default()
        },
    )
    .await;
    let lease = ms(300);
    let dead = d.spawn("dead", "jobs", lease);
    let rescue = async {
        d.script.started.notified().await;
        dead.abort();
        let _ = dead.await;
        Some(d.spawn("alive", "jobs", lease))
    };
    let (out, alive) = tokio::join!(d.solve("req-d2"), rescue);
    alive.unwrap().abort();
    assert_eq!(out.status, SolveStatus::Verified, "{out:?}");
    let attempt = d.events("req-d2-a-1").await;
    let resumed: Vec<bool> = attempt
        .iter()
        .filter_map(|e| match e.kind {
            EventKind::RunStarted { resumed, .. } => Some(resumed),
            _ => None,
        })
        .collect();
    assert_eq!(resumed, [false, true]);
    let r = reports(&attempt);
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].worker, "alive");
    assert_eq!(d.script.total.load(Ordering::SeqCst), 1);
    let rec = recorded(&d.events("req-d2").await);
    assert_eq!(rec.len(), 1);
    assert_eq!(rec[0].0, "req-d2-a-1");
    assert!(rec[0].2);
    assert_eq!(
        std::fs::read_to_string(d.workdir().join("a.txt")).unwrap(),
        "a\n"
    );
    assert!(left_in(&d.state.path().join("jobs")).is_empty());
}

#[tokio::test]
async fn a_lost_worker_without_its_worktree_restarts_in_a_fresh_session() {
    let d = dist(
        vec![plan_node("a", &["a.txt"], "test -f a.txt")],
        Script {
            hang_first: true,
            ..Script::default()
        },
    )
    .await;
    let lease = ms(300);
    let dead = d.spawn("dead", "jobs-dead", lease);
    let rescue = async {
        d.script.started.notified().await;
        dead.abort();
        let _ = dead.await;
        Some(d.spawn("alive", "jobs-alive", lease))
    };
    let (out, alive) = tokio::join!(d.solve("req-d3"), rescue);
    alive.unwrap().abort();
    assert_eq!(out.status, SolveStatus::Verified, "{out:?}");
    let old = d.events("req-d3-a-1").await;
    match &old.last().unwrap().kind {
        EventKind::RunEnded { reason, detail } => {
            assert_eq!(*reason, RunEndReason::Error);
            assert_eq!(detail.as_deref(), Some(WORKER_LOST));
        }
        other => panic!("the lost session ends with {other:?}"),
    }
    assert!(reports(&old).is_empty());
    let fresh = d.events("req-d3-a-1-w2").await;
    assert_eq!(reports(&fresh).len(), 1);
    let rec = recorded(&d.events("req-d3").await);
    assert_eq!(rec.len(), 1);
    assert_eq!(rec[0].0, "req-d3-a-1-w2");
    assert!(rec[0].2);
    assert_eq!(d.script.total.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn duplicate_delivery_of_a_finished_job_does_not_run_the_model_again() {
    let d = dist(
        vec![plan_node("a", &["a.txt"], "test -f a.txt")],
        Script::default(),
    )
    .await;
    let worker = d.spawn("w1", "jobs", Duration::from_secs(30));
    let out = d.solve("req-d4").await;
    worker.abort();
    assert_eq!(out.status, SolveStatus::Verified, "{out:?}");
    assert_eq!(*d.script.seen_charged.lock().unwrap(), [MicroUsd(30_000)]);
    assert_eq!(d.ledger.charged(), MicroUsd(0));
    let calls = d.provider.agent_calls.load(Ordering::SeqCst);
    let job = d.recording.jobs.lock().unwrap()[0].clone();
    let first = reports(&d.events("req-d4-a-1").await).remove(0);
    let w = d.worker("w2", "jobs", Duration::from_secs(30));
    aos_bus::publish_json(d.bus.as_ref(), "again", ATTEMPTS_SUBJECT, &job)
        .await
        .unwrap();
    assert!(w.step().await.unwrap());
    assert!(
        d.bus
            .pull(ATTEMPTS_SUBJECT, 8, Duration::from_secs(1))
            .await
            .unwrap()
            .is_empty()
    );
    let runner = d.runner("w3", "jobs", None);
    let again = runner.run_delivery(job.clone(), 2).await.unwrap();
    assert_eq!(again, first);
    assert_eq!(d.provider.agent_calls.load(Ordering::SeqCst), calls);
    assert_eq!(d.script.total.load(Ordering::SeqCst), 1);
    assert!(
        d.bus
            .pull(
                &results_subject(&job.key.request),
                8,
                Duration::from_secs(1)
            )
            .await
            .unwrap()
            .len()
            <= 1
    );
}

#[tokio::test]
async fn the_per_attempt_cap_is_enforced_on_the_worker() {
    let d = dist(
        vec![plan_node("a", &["a.txt"], "test -f a.txt")],
        Script::default(),
    )
    .await;
    let w = Worker::new(
        d.bus.clone(),
        d.runner("w1", "jobs", Some(MicroUsd(1_000_000))),
        WorkerConfig {
            lease: Duration::from_secs(30),
            poll: ms(10),
            concurrency: 1,
            subjects: Subjects::default(),
        },
    );
    let worker = tokio::spawn(async move { w.run(CancelToken::default()).await });
    let out = d.solve("req-d5").await;
    worker.abort();
    assert_eq!(out.status, SolveStatus::Failed, "{out:?}");
    let rec = recorded(&d.events("req-d5").await);
    assert!(!rec.is_empty());
    assert!(
        rec[0]
            .3
            .starts_with("attempt budget exceeded ($0.0000 of $0.0300)"),
        "{rec:?}"
    );
    assert!(!rec[0].4);
    assert_eq!(d.provider.agent_calls.load(Ordering::SeqCst), 0);
    assert_eq!(d.ledger.charged(), MicroUsd(0));
}

#[tokio::test]
async fn a_failed_attempt_escalates_through_the_bus() {
    let d = dist(
        vec![plan_node("a", &["a.txt"], "test -f a.txt")],
        Script {
            skip_first: Some("a".to_owned()),
            ..Script::default()
        },
    )
    .await;
    let worker = d.spawn("w1", "jobs", Duration::from_secs(30));
    let out = d.solve("req-d6").await;
    worker.abort();
    assert_eq!(out.status, SolveStatus::Verified, "{out:?}");
    let rec = recorded(&d.events("req-d6").await);
    assert_eq!(rec.len(), 2, "{rec:?}");
    assert!(!rec[0].2);
    assert!(rec[1].2);
    let jobs = d.recording.jobs.lock().unwrap().clone();
    assert_eq!(
        jobs.iter().map(|j| j.key.id()).collect::<Vec<_>>(),
        ["req-d6:a:1", "req-d6:a:2"]
    );
    assert_ne!(jobs[0].choice, jobs[1].choice);
    for s in ["req-d6-a-1", "req-d6-a-2"] {
        assert_eq!(reports(&d.events(s).await).len(), 1, "{s}");
    }
    assert_eq!(
        merged(&d.events("req-d6").await),
        [("a".to_owned(), vec!["a.txt".to_owned()])]
    );
}

#[tokio::test]
async fn distributed_attempts_refuse_a_workdir_that_is_not_a_repo_top_level() {
    let d = dist(
        vec![plan_node("a", &["a.txt"], "test -f a.txt")],
        Script::default(),
    )
    .await;
    let sub = d.workdir().join("sub");
    std::fs::create_dir(&sub).unwrap();
    let mut opts = SolveOpts::new(RequestId::new("req-d7").unwrap());
    opts.rust_gate = false;
    let out = d
        .kernel
        .solve("build", &sub.to_string_lossy(), opts, &|_| {})
        .await
        .unwrap();
    assert_eq!(out.status, SolveStatus::Failed);
    assert!(
        out.detail
            .as_deref()
            .unwrap_or_default()
            .contains("distributed attempts need"),
        "{out:?}"
    );
    assert!(d.recording.jobs.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn live_nats_and_postgres_finish_a_request_after_a_worker_is_killed() {
    let (Ok(nats), Ok(pg)) = (
        std::env::var("AOS_TEST_NATS_URL"),
        std::env::var("AOS_TEST_PG_URL"),
    ) else {
        println!(
            "skipping: set AOS_TEST_NATS_URL and AOS_TEST_PG_URL to run the live distributed test"
        );
        return;
    };
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let tag = format!("t{}", nanos % 1_000_000_000_000);
    let schema = format!("aos_dist_{tag}");
    let admin = sqlx::PgPool::connect(&pg).await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(&admin)
        .await
        .unwrap();
    let store = Arc::new(PgEventLog::connect_in(&pg, Some(&schema)).await.unwrap());
    let connect = || async {
        let bus: Arc<dyn Bus> = Arc::new(
            JetStreamBus::connect(&nats, &tag, BusConfig::default())
                .await
                .unwrap(),
        );
        bus
    };
    let d = dist_on(
        vec![
            plan_node("a", &["a.txt"], "test -f a.txt"),
            plan_node("b", &["b.txt"], "test -f b.txt"),
        ],
        Script {
            hang_first: true,
            ..Script::default()
        },
        store.clone(),
        connect().await,
        Subjects::under(&tag),
    )
    .await;
    let lease = Duration::from_secs(2);
    let dead = d.spawn_on(connect().await, "dead", "jobs", lease);
    let rescue = async {
        d.script.started.notified().await;
        dead.abort();
        let _ = dead.await;
        Some(d.spawn_on(connect().await, "alive", "jobs", lease))
    };
    let request = format!("req-{tag}");
    let (out, alive) = tokio::join!(d.solve(&request), rescue);
    alive.unwrap().abort();
    assert_eq!(out.status, SolveStatus::Verified, "{out:?}");
    assert_eq!(
        merged(&d.events(&request).await),
        [
            ("a".to_owned(), vec!["a.txt".to_owned()]),
            ("b".to_owned(), vec!["b.txt".to_owned()])
        ]
    );
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&admin)
        .await
        .unwrap();
}
