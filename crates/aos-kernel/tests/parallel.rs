#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aos_core::{BoxFuture, Event, EventKind, MicroUsd, ModelRef, ProviderId, RequestId};
use aos_harness::approval::DenyAll;
use aos_harness::{AgentLoop, CancelToken};
use aos_kernel::{
    AttemptEnv, KernelDeps, LocalKernel, SolveOpts, SolveOutcome, SolveStatus, WorktreeDeps,
};
use aos_model::{
    ChatRequest, ChatResponse, Cost, ModelCapabilities, ModelProvider, Part, SpendLedger,
    SpendLimit, StopReason, Usage,
};
use aos_planner::LlmPlanner;
use aos_router::PolicyRouter;
use aos_sandbox::{Confinement, LocalSandbox, Sandbox, SandboxSpec};
use aos_store::{EventLog, MemoryEventLog};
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

struct Scripted {
    id: ProviderId,
    plan: String,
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

#[derive(Default)]
struct Script {
    barrier: Option<Arc<tokio::sync::Barrier>>,
    conflict_in: Option<PathBuf>,
    cancel: Option<CancelToken>,
    roots: Mutex<Vec<(String, PathBuf)>>,
    refs: Mutex<Vec<String>>,
    calls: Mutex<BTreeMap<String, u32>>,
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
            s.roots
                .lock()
                .unwrap()
                .push((node.clone(), ctx.root.clone()));
            s.refs
                .lock()
                .unwrap()
                .push(git(&ctx.root, &["for-each-ref", "--format=%(refname)"]));
            let n = {
                let mut calls = s.calls.lock().unwrap();
                let n = calls.entry(node.clone()).or_default();
                *n += 1;
                *n
            };
            match &s.conflict_in {
                Some(workdir) => {
                    std::fs::write(ctx.root.join("f.txt"), format!("agent {n}\n")).unwrap();
                    if n == 1 {
                        std::fs::write(workdir.join("f.txt"), "user\n").unwrap();
                    }
                }
                None => {
                    std::fs::write(ctx.root.join(format!("{node}.txt")), format!("{node}\n"))
                        .unwrap();
                }
            }
            if let Some(b) = &s.barrier {
                b.wait().await;
            }
            if let Some(c) = &s.cancel {
                c.cancel();
                for _ in 0..8 {
                    tokio::task::yield_now().await;
                }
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

fn plan_node(id: &str, deps: &[&str], write: &[&str], verify: &str) -> serde_json::Value {
    json!({
        "id": id, "title": format!("node {id}"), "goal": "do it", "acceptance": ["done"],
        "verify": [verify], "complexity": 1, "risk": "low", "deps": deps, "write": write
    })
}

struct Rig {
    repo: tempfile::TempDir,
    state: tempfile::TempDir,
    log: Arc<MemoryEventLog>,
    kernel: LocalKernel,
}

impl Rig {
    fn workdir(&self) -> PathBuf {
        self.repo.path().canonicalize().unwrap()
    }

    fn worktrees(&self) -> PathBuf {
        self.state.path().join("worktrees")
    }

    fn leftovers(&self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        if let Ok(requests) = std::fs::read_dir(self.worktrees()) {
            for r in requests.flatten() {
                out.push(r.path());
            }
        }
        out
    }

    fn repo_state(&self) -> (String, String, String, usize) {
        let w = self.workdir();
        (
            git(&w, &["rev-parse", "HEAD"]),
            git(&w, &["for-each-ref"]),
            git(&w, &["ls-files", "-s"]),
            git(&w, &["worktree", "list", "--porcelain"])
                .lines()
                .filter(|l| l.starts_with("worktree "))
                .count(),
        )
    }

    async fn solve(
        &self,
        request: &str,
        parallel: usize,
        cancel: Option<CancelToken>,
    ) -> SolveOutcome {
        let mut opts = SolveOpts::new(RequestId::new(request).unwrap());
        opts.parallel = parallel;
        opts.rust_gate = false;
        if let Some(c) = cancel {
            opts.cancel = c;
        }
        let workdir = self.workdir().to_string_lossy().into_owned();
        tokio::time::timeout(
            Duration::from_secs(60),
            self.kernel
                .solve("build the thing", &workdir, opts, &|_| {}),
        )
        .await
        .expect("the solve hung: the nodes did not run concurrently")
        .unwrap()
    }

    async fn events(&self, request: &str) -> Vec<Event> {
        let session = aos_core::SessionId::new(request).unwrap();
        self.log.read(&session, 0).await.unwrap()
    }
}

async fn rig(nodes: Vec<serde_json::Value>, script: Arc<Script>) -> Rig {
    rig_in(tempfile::tempdir().unwrap(), nodes, script).await
}

async fn rig_in(
    repo: tempfile::TempDir,
    nodes: Vec<serde_json::Value>,
    script: Arc<Script>,
) -> Rig {
    if !repo.path().join(".git").exists() {
        git(repo.path(), &["init", "-q"]);
        std::fs::write(repo.path().join("README"), "base\n").unwrap();
        std::fs::write(repo.path().join("f.txt"), "base\n").unwrap();
        std::fs::write(repo.path().join(".gitignore"), "target/\n").unwrap();
        git(repo.path(), &["add", "-A"]);
        git(repo.path(), &["commit", "-q", "-m", "base"]);
    }
    let state = tempfile::tempdir().unwrap();
    let provider: Arc<dyn ModelProvider> = Arc::new(Scripted {
        id: pid(),
        plan: json!({ "nodes": nodes }).to_string(),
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
    let log = Arc::new(MemoryEventLog::default());
    let agent_log: Arc<dyn EventLog> = log.clone();
    let agent_provider = provider.clone();
    let agents: aos_kernel::AgentFactory = Arc::new(move |env: &AttemptEnv<'_>| {
        let tools: Vec<Arc<dyn Tool>> = vec![Arc::new(Act(script.clone()))];
        Ok(AgentLoop::new(
            agent_provider.clone(),
            agent_log.clone(),
            ToolSet::new(tools).map_err(|e| e.to_string())?,
            Arc::new(DenyAll),
            ToolContext {
                sandbox: env.sandbox.clone(),
                root: env.root.to_path_buf(),
                caps: None,
            },
        ))
    });
    let deps = KernelDeps {
        planner: Arc::new(LlmPlanner::new(provider.clone()).unwrap()),
        router: Arc::new(PolicyRouter::new(|_| true, |_, _| false)),
        verifier: Arc::new(CommandVerifier::new(sandbox.clone())),
        sandbox: id,
        log: log.clone(),
        ledger: Arc::new(SpendLedger::new(SpendLimit {
            cap: MicroUsd(5_000_000),
            max_requests_per_minute: 1000,
        })),
        provider: pid(),
        pricing: None,
        agents,
        context: None,
    };
    let kernel = LocalKernel::new(deps).with_worktrees(WorktreeDeps {
        sandbox,
        spec,
        dir: state.path().join("worktrees"),
    });
    Rig {
        repo,
        state,
        log,
        kernel,
    }
}

fn spans(events: &[Event]) -> BTreeMap<String, (usize, usize)> {
    let mut out: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    for (i, e) in events.iter().enumerate() {
        let Some(node) = &e.node else { continue };
        let span = out.entry(node.to_string()).or_insert((i, i));
        match e.kind {
            EventKind::NodeRouted { .. } => span.0 = span.0.min(i),
            EventKind::AttemptRecorded { .. } => span.1 = span.1.max(i),
            _ => {}
        }
    }
    out
}

fn overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < b.1 && b.0 < a.1
}

fn merged(events: &[Event]) -> Vec<(String, Vec<String>)> {
    events
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::NodeMerged { files } => {
                Some((e.node.as_ref().unwrap().to_string(), files.clone()))
            }
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn two_disjoint_nodes_run_at_once_and_both_merge_without_touching_refs() {
    let script = Arc::new(Script {
        barrier: Some(Arc::new(tokio::sync::Barrier::new(2))),
        ..Script::default()
    });
    let r = rig(
        vec![
            plan_node("a", &[], &["a.txt"], "test -f a.txt"),
            plan_node("b", &[], &["b.txt"], "test -f b.txt"),
        ],
        script.clone(),
    )
    .await;
    std::fs::write(r.workdir().join("dirty.txt"), "user work\n").unwrap();
    let before = r.repo_state();
    let out = r.solve("req-p1", 2, None).await;
    assert_eq!(out.status, SolveStatus::Verified, "{out:?}");
    assert!(out.verified);
    let w = r.workdir();
    assert_eq!(std::fs::read_to_string(w.join("a.txt")).unwrap(), "a\n");
    assert_eq!(std::fs::read_to_string(w.join("b.txt")).unwrap(), "b\n");
    assert_eq!(
        std::fs::read_to_string(w.join("dirty.txt")).unwrap(),
        "user work\n"
    );
    let events = r.events("req-p1").await;
    let s = spans(&events);
    assert!(overlap(s["a"], s["b"]), "{s:?}");
    let mut m = merged(&events);
    m.sort();
    assert_eq!(
        m,
        [
            ("a".to_owned(), vec!["a.txt".to_owned()]),
            ("b".to_owned(), vec!["b.txt".to_owned()])
        ]
    );
    for (_, root) in script.roots.lock().unwrap().iter() {
        assert!(root.starts_with(r.worktrees().canonicalize().unwrap()));
        assert!(!root.starts_with(&w));
    }
    assert_eq!(r.repo_state(), before);
    assert_eq!(git(&w, &["for-each-ref", "refs/aos"]), "");
    let seen = script.refs.lock().unwrap().clone();
    assert!(!seen.is_empty());
    for refs in seen {
        assert!(
            refs.lines()
                .all(|l| l.starts_with("refs/aos/snapshots/req-p1/") || before.1.contains(l)),
            "{refs}"
        );
        assert!(refs.contains("refs/aos/snapshots/req-p1/"), "{refs}");
    }
    assert_eq!(git(&w, &["diff", "--cached", "--name-only"]), "");
    assert!(r.leftovers().is_empty(), "{:?}", r.leftovers());
}

#[tokio::test]
async fn overlapping_scopes_run_one_after_the_other() {
    let r = rig(
        vec![
            plan_node("a", &[], &["src/**", "a.txt"], "test -f a.txt"),
            plan_node("b", &[], &["src/b.rs", "b.txt"], "test -f b.txt"),
            plan_node("c", &[], &["docs/c.md", "c.txt"], "test -f c.txt"),
        ],
        Arc::new(Script::default()),
    )
    .await;
    let out = r.solve("req-p2", 4, None).await;
    assert!(out.verified, "{out:?}");
    let s = spans(&r.events("req-p2").await);
    assert!(!overlap(s["a"], s["b"]), "{s:?}");
    assert!(s["a"].1 < s["b"].0, "{s:?}");
    assert!(overlap(s["a"], s["c"]), "{s:?}");
    assert!(r.leftovers().is_empty());
}

#[tokio::test]
async fn a_node_with_an_empty_write_scope_runs_alone() {
    let r = rig(
        vec![
            plan_node("a", &[], &[], "test -f a.txt"),
            plan_node("b", &[], &["b.txt"], "test -f b.txt"),
            plan_node("c", &[], &["c.txt"], "test -f c.txt"),
        ],
        Arc::new(Script::default()),
    )
    .await;
    let out = r.solve("req-p3", 3, None).await;
    assert!(out.verified, "{out:?}");
    let s = spans(&r.events("req-p3").await);
    assert!(
        !overlap(s["a"], s["b"]) && !overlap(s["a"], s["c"]),
        "{s:?}"
    );
    assert!(overlap(s["b"], s["c"]), "{s:?}");
    for f in ["a.txt", "b.txt", "c.txt"] {
        assert!(r.workdir().join(f).is_file(), "{f}");
    }
}

#[tokio::test]
async fn a_merge_conflict_fails_the_attempt_and_the_retry_merges_from_a_fresh_snapshot() {
    let repo = tempfile::tempdir().unwrap();
    let script = Arc::new(Script {
        conflict_in: Some(repo.path().canonicalize().unwrap()),
        ..Script::default()
    });
    let r = rig_in(
        repo,
        vec![plan_node("a", &[], &["f.txt"], "true")],
        script.clone(),
    )
    .await;
    let out = r.solve("req-p4", 2, None).await;
    assert!(out.verified, "{out:?}");
    let attempts = &out.nodes[0].attempts;
    assert_eq!(attempts.len(), 2, "{attempts:?}");
    assert!(!attempts[0].passed);
    assert_eq!(attempts[0].reason, "merge conflict: f.txt");
    assert!(attempts[1].passed);
    assert_eq!(
        std::fs::read_to_string(r.workdir().join("f.txt")).unwrap(),
        "agent 2\n"
    );
    let roots = script.roots.lock().unwrap().clone();
    assert_eq!(roots.len(), 2);
    assert_ne!(roots[0].1, roots[1].1);
    assert_eq!(
        merged(&r.events("req-p4").await),
        [("a".to_owned(), vec!["f.txt".to_owned()])]
    );
    assert!(r.leftovers().is_empty());
}

#[tokio::test]
async fn worktrees_are_removed_after_a_failed_request() {
    let r = rig(
        vec![plan_node("a", &[], &["a.txt"], "false")],
        Arc::new(Script::default()),
    )
    .await;
    let before = r.repo_state();
    let out = r.solve("req-p5", 2, None).await;
    assert_eq!(out.status, SolveStatus::Failed, "{out:?}");
    assert!(out.nodes.iter().flat_map(|n| &n.attempts).count() >= 2);
    assert!(r.leftovers().is_empty(), "{:?}", r.leftovers());
    assert_eq!(r.repo_state(), before);
    assert!(!r.workdir().join("a.txt").exists());
}

#[tokio::test]
async fn worktrees_are_removed_after_a_cancel() {
    let cancel = CancelToken::default();
    let r = rig(
        vec![plan_node("a", &[], &["a.txt"], "test -f a.txt")],
        Arc::new(Script {
            cancel: Some(cancel.clone()),
            ..Script::default()
        }),
    )
    .await;
    let before = r.repo_state();
    let out = r.solve("req-p6", 2, Some(cancel)).await;
    assert_eq!(out.status, SolveStatus::Cancelled, "{out:?}");
    assert!(r.leftovers().is_empty(), "{:?}", r.leftovers());
    assert_eq!(r.repo_state(), before);
    assert!(!r.workdir().join("a.txt").exists());
}

#[tokio::test]
async fn parallel_one_runs_in_place_and_creates_no_worktree() {
    let script = Arc::new(Script::default());
    let r = rig(
        vec![
            plan_node("a", &[], &["a.txt"], "test -f a.txt"),
            plan_node("b", &[], &["b.txt"], "test -f b.txt"),
        ],
        script.clone(),
    )
    .await;
    let out = r.solve("req-p7", 1, None).await;
    assert!(out.verified, "{out:?}");
    assert!(!r.worktrees().exists());
    for (_, root) in script.roots.lock().unwrap().iter() {
        assert_eq!(root, &r.workdir());
    }
    let events = r.events("req-p7").await;
    assert!(merged(&events).is_empty());
    let s = spans(&events);
    assert!(s["a"].1 < s["b"].0, "{s:?}");
}

#[tokio::test]
async fn a_leftover_worktree_from_a_crash_is_pruned_on_the_next_solve() {
    let r = rig(
        vec![plan_node("a", &[], &["a.txt"], "test -f a.txt")],
        Arc::new(Script::default()),
    )
    .await;
    let w = r.workdir();
    let stale = r.worktrees().join("req-crashed");
    std::fs::create_dir_all(&stale).unwrap();
    std::fs::write(stale.join("owner"), "4000000000").unwrap();
    let left = stale.join("a-1");
    git(
        &w,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            left.to_str().unwrap(),
            "HEAD",
        ],
    );
    let foreign = r.worktrees().join("not-ours");
    std::fs::create_dir_all(&foreign).unwrap();
    let out = r.solve("req-p8", 2, None).await;
    assert!(out.verified, "{out:?}");
    assert!(!stale.exists());
    assert!(foreign.exists());
    assert_eq!(r.leftovers(), [foreign]);
    assert_eq!(r.repo_state().3, 1);
}
