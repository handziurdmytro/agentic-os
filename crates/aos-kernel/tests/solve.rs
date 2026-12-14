#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use aos_context::{ContextAssembler, ContextItem, ContextPack, ContextQuery};
use aos_core::{
    BoxFuture, Effort, EventKind, MicroUsd, ModelChoice, ModelRef, ProviderId, RequestId, Tier,
};
use aos_harness::AgentLoop;
use aos_harness::approval::DenyAll;
use aos_kernel::{
    ContextBudgets, KernelDeps, LocalKernel, Progress, SolveOpts, SolveOutcome, SolveStatus,
    attempt_input,
};
use aos_model::decide::FakeDecider;
use aos_model::fake::FakeProvider;
use aos_model::{
    ChatRequest, ChatResponse, Cost, ModelCapabilities, ModelProvider, Part, SpendLedger,
    SpendLimit, StopReason, Usage,
};
use aos_model::{Decision, DecisionValue, Question};
use aos_planner::LlmPlanner;
use aos_router::PolicyRouter;
use aos_sandbox::{Confinement, LocalSandbox, Sandbox, SandboxSpec};
use aos_store::{EventLog, MemoryEventLog};
use aos_tools::fs::{ReadFile, WriteFile};
use aos_tools::{ReadTracker, Risk, Tool, ToolContext, ToolOutput, ToolSet, ToolSpec};
use aos_verify::CommandVerifier;
use serde_json::json;

const MODELS: [&str; 4] = [
    "claude-haiku-5-5",
    "claude-sonnet-5-5",
    "claude-opus-5-5",
    "claude-fable-5-2",
];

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

fn fake() -> Arc<FakeProvider> {
    let mut f = FakeProvider::new(pid(), 0);
    for m in MODELS {
        f = f.with_model(m, caps());
    }
    Arc::new(f)
}

fn text(t: &str, cost: u64) -> aos_model::Result<ChatResponse> {
    Ok(ChatResponse {
        model: ModelRef::new(pid(), "claude-opus-5-5").unwrap(),
        parts: vec![Part::Text { text: t.into() }],
        stop: StopReason::EndTurn,
        usage: Usage::default(),
        cost: Cost::Priced(MicroUsd(cost)),
    })
}

fn node(id: &str, deps: &[&str], complexity: u8, verify: &str) -> serde_json::Value {
    json!({
        "id": id, "title": format!("node {id}"), "goal": "do it", "acceptance": ["done"],
        "verify": [verify], "complexity": complexity, "risk": "low", "deps": deps
    })
}

fn plan(nodes: Vec<serde_json::Value>) -> String {
    json!({ "nodes": nodes }).to_string()
}

struct Metered {
    inner: Arc<FakeProvider>,
    ledger: Arc<SpendLedger>,
    worst: MicroUsd,
}

impl ModelProvider for Metered {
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
            let actual = match resp.cost {
                Cost::Priced(c) => c,
                _ => MicroUsd(0),
            };
            reservation.settle(actual);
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

struct Harness {
    _dir: tempfile::TempDir,
    workdir: String,
    log: Arc<MemoryEventLog>,
    kernel: LocalKernel,
}

async fn harness(provider: Arc<dyn ModelProvider>, ledger: Arc<SpendLedger>) -> Harness {
    harness_with(provider, ledger, None).await
}

async fn harness_with(
    provider: Arc<dyn ModelProvider>,
    ledger: Arc<SpendLedger>,
    judge: Option<Arc<dyn aos_model::Decider>>,
) -> Harness {
    build(provider, ledger, judge, None, false).await
}

async fn harness_decider(
    provider: Arc<dyn ModelProvider>,
    ledger: Arc<SpendLedger>,
    decider: Arc<dyn aos_model::Decider>,
) -> Harness {
    build(provider, ledger, None, Some(decider), false).await
}

async fn build(
    provider: Arc<dyn ModelProvider>,
    ledger: Arc<SpendLedger>,
    judge: Option<Arc<dyn aos_model::Decider>>,
    decider: Option<Arc<dyn aos_model::Decider>>,
    advisor_ok: bool,
) -> Harness {
    build_routed(provider, ledger, judge, decider, advisor_ok, None, None).await
}

async fn build_routed(
    provider: Arc<dyn ModelProvider>,
    ledger: Arc<SpendLedger>,
    judge: Option<Arc<dyn aos_model::Decider>>,
    decider: Option<Arc<dyn aos_model::Decider>>,
    advisor_ok: bool,
    router: Option<Arc<dyn aos_router::Router>>,
    context: Option<Arc<dyn ContextAssembler>>,
) -> Harness {
    build_full(
        provider, ledger, judge, decider, advisor_ok, router, context, false,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn build_full(
    provider: Arc<dyn ModelProvider>,
    ledger: Arc<SpendLedger>,
    judge: Option<Arc<dyn aos_model::Decider>>,
    decider: Option<Arc<dyn aos_model::Decider>>,
    advisor_ok: bool,
    router: Option<Arc<dyn aos_router::Router>>,
    context: Option<Arc<dyn ContextAssembler>>,
    fs_tools: bool,
) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let workdir = dir.path().to_string_lossy().into_owned();
    let sandbox = Arc::new(LocalSandbox::default());
    let id = sandbox
        .create(SandboxSpec {
            repo: dir.path().to_path_buf(),
            base_rev: None,
            confinement: Confinement::None,
            network: false,
            max_memory_bytes: None,
            worktree: None,
        })
        .await
        .unwrap();
    let log = Arc::new(MemoryEventLog::default());
    let agent_log: Arc<dyn EventLog> = log.clone();
    let agent_provider = provider.clone();
    let agents: aos_kernel::AgentFactory = Arc::new(move |env: &aos_kernel::AttemptEnv<'_>| {
        let ctx = ToolContext {
            sandbox: env.sandbox.clone(),
            root: env.root.to_path_buf(),
            caps: None,
        };
        let tools: Vec<Arc<dyn Tool>> = if fs_tools {
            let tracker = Arc::new(ReadTracker::new());
            vec![
                Arc::new(ReadFile::new(tracker.clone())),
                Arc::new(WriteFile::new(tracker)),
                Arc::new(SandboxedShell),
            ]
        } else {
            vec![]
        };
        Ok(AgentLoop::new(
            agent_provider.clone(),
            agent_log.clone(),
            ToolSet::new(tools).map_err(|e| e.to_string())?,
            Arc::new(DenyAll),
            ctx.clone(),
        ))
    });
    let caps_provider = provider.clone();
    let deps = KernelDeps {
        planner: Arc::new(LlmPlanner::new(provider.clone()).unwrap()),
        router: router.unwrap_or_else(|| {
            Arc::new(PolicyRouter::new(
                move |m| caps_provider.capabilities(m).is_some(),
                move |_, _| advisor_ok,
            ))
        }),
        verifier: Arc::new(match judge {
            Some(j) => CommandVerifier::new(sandbox).with_judge(j.clone(), 0.5, j),
            None => CommandVerifier::new(sandbox),
        }),
        sandbox: id,
        log: log.clone(),
        ledger,
        provider: pid(),
        pricing: Some(provider.clone()),
        agents,
        context,
    };
    let kernel = match decider {
        Some(d) => LocalKernel::new(deps).with_decider(d),
        None => LocalKernel::new(deps),
    };
    Harness {
        _dir: dir,
        workdir,
        log,
        kernel,
    }
}

fn ledger(cap: u64) -> Arc<SpendLedger> {
    Arc::new(SpendLedger::new(SpendLimit {
        cap: MicroUsd(cap),
        max_requests_per_minute: 1000,
    }))
}

async fn solve(h: &Harness, request: &str) -> (SolveOutcome, Vec<SolveOutcome>) {
    let seen: Mutex<Vec<SolveOutcome>> = Mutex::new(Vec::new());
    let observer = |p: Progress<'_>| {
        if let Progress::Outcome(o) = p {
            seen.lock().unwrap().push(o.clone());
        }
    };
    let opts = SolveOpts::new(RequestId::new(request).unwrap());
    let out = h
        .kernel
        .solve("build the thing", &h.workdir, opts, &observer)
        .await
        .unwrap();
    (out, seen.into_inner().unwrap())
}

async fn solve_at_input(
    h: &Harness,
    request: &str,
    input: u64,
) -> (SolveOutcome, Vec<SolveOutcome>) {
    let mut opts = SolveOpts::new(RequestId::new(request).unwrap());
    opts.attempt_input_tokens = input;
    opts.context_budgets = no_context_budget();
    let out = h
        .kernel
        .solve("build the thing", &h.workdir, opts, &|_| {})
        .await
        .unwrap();
    (out, Vec::new())
}

async fn solve_cheap(h: &Harness, request: &str) -> (SolveOutcome, Vec<SolveOutcome>) {
    let mut opts = SolveOpts::new(RequestId::new(request).unwrap());
    opts.attempt_input_tokens = 0;
    opts.context_budgets = no_context_budget();
    opts.max_output_tokens = 1;
    let out = h
        .kernel
        .solve("build the thing", &h.workdir, opts, &|_| {})
        .await
        .unwrap();
    (out, Vec::new())
}

#[tokio::test]
async fn two_nodes_pass_first_try() {
    let f = fake();
    f.push(text(
        &plan(vec![
            node("a", &[], 1, "true"),
            node("b", &["a"], 3, "true"),
        ]),
        100,
    ));
    f.push(text("done a", 10));
    f.push(text("done b", 20));
    let h = harness(f.clone(), ledger(5_000_000)).await;
    let (out, seen) = solve(&h, "req-1").await;
    assert_eq!(out.status, SolveStatus::Verified);
    assert!(out.verified);
    assert_eq!(out.cost, MicroUsd(130));
    assert_eq!(out.nodes.len(), 2);
    assert!(out.nodes.iter().all(|n| n.passed && n.attempts.len() == 1));
    assert_eq!(out.nodes[0].attempts[0].model, "claude-haiku-5-5");
    assert_eq!(out.nodes[0].attempts[0].effort, Some(Effort::Low));
    assert_eq!(out.nodes[1].attempts[0].model, "claude-sonnet-5-5");
    assert_eq!(out.nodes[0].attempts[0].session.as_str(), "req-1-a-1");
    assert!(seen.len() >= 3);
    let models: Vec<String> = f.requests().iter().map(|r| r.model.model.clone()).collect();
    assert_eq!(
        models,
        ["claude-opus-5-5", "claude-haiku-5-5", "claude-sonnet-5-5"]
    );
}

#[tokio::test]
async fn failed_verify_escalates_to_next_rung() {
    let f = fake();
    f.push(text(
        &plan(vec![node(
            "a",
            &[],
            2,
            "test -f marker || { touch marker; exit 1; }",
        )]),
        0,
    ));
    f.push(text("first try", 0));
    f.push(text("second try", 0));
    let h = harness(f.clone(), ledger(5_000_000)).await;
    let (out, _) = solve(&h, "req-2").await;
    assert!(out.verified, "{out:?}");
    let attempts = &out.nodes[0].attempts;
    assert_eq!(attempts.len(), 2);
    assert!(!attempts[0].passed && attempts[1].passed);
    assert_eq!(
        (attempts[0].model.as_str(), attempts[0].effort),
        ("claude-haiku-5-5", Some(Effort::High))
    );
    assert_eq!(
        (attempts[1].model.as_str(), attempts[1].effort),
        ("claude-sonnet-5-5", Some(Effort::Low))
    );
    let retry = &f.requests()[2];
    assert_eq!(retry.model.model, "claude-sonnet-5-5");
    let Part::Text { text } = &retry.messages[0].parts[0] else {
        panic!("expected text");
    };
    assert!(text.contains("previous attempt"), "{text}");
    assert!(text.contains("marker"), "{text}");
}

#[tokio::test]
async fn budget_exhausted_stops_cleanly() {
    let f = fake();
    f.push(text(&plan(vec![node("a", &[], 1, "false")]), 500));
    f.push(text("tried", 600));
    let l = ledger(1500);
    let metered = Arc::new(Metered {
        inner: f.clone(),
        ledger: l.clone(),
        worst: MicroUsd(1000),
    });
    let h = harness(metered, l).await;
    let (out, _) = solve_cheap(&h, "req-3").await;
    assert_eq!(out.status, SolveStatus::BudgetExceeded, "{out:?}");
    assert!(!out.verified);
    assert_eq!(f.requests().len(), 2);
    assert_eq!(out.nodes[0].attempts.len(), 2);
    assert!(!out.nodes[0].attempts[0].passed);
    assert_eq!(out.cost, MicroUsd(1100));
}

#[tokio::test]
async fn request_log_records_received_routed_verified_in_order() {
    let f = fake();
    f.push(text(&plan(vec![node("a", &[], 1, "true")]), 0));
    f.push(text("ok", 0));
    let h = harness(f, ledger(5_000_000)).await;
    let (out, _) = solve(&h, "req-4").await;
    assert!(out.verified);
    let session = aos_core::SessionId::new("req-4").unwrap();
    let events = h.log.read(&session, 0).await.unwrap();
    let kinds: Vec<&str> = events
        .iter()
        .map(|e| match &e.kind {
            EventKind::RequestReceived { .. } => "received",
            EventKind::NodeRouted { .. } => "routed",
            EventKind::Verified { passed: true, .. } => "verified",
            EventKind::Planned { .. } => "planned",
            EventKind::AttemptRecorded { .. } => "recorded",
            EventKind::RunEnded { .. } => "ended",
            _ => "other",
        })
        .collect();
    assert_eq!(
        kinds,
        [
            "received", "planned", "routed", "verified", "recorded", "ended"
        ]
    );
    assert!(events[0].node.is_none());
    assert_eq!(events[2].node.as_ref().map(|n| n.as_str()), Some("a"));
    assert_eq!(events[3].node.as_ref().map(|n| n.as_str()), Some("a"));
    let attempt = aos_core::SessionId::new("req-4-a-1").unwrap();
    assert!(!h.log.read(&attempt, 0).await.unwrap().is_empty());
}

#[tokio::test]
async fn exhausted_node_replans_once_then_fails() {
    let f = fake();
    f.push(text(&plan(vec![node("a", &[], 4, "false")]), 0));
    for _ in 0..3 {
        f.push(text("tried", 0));
    }
    f.push(text(&plan(vec![node("a2", &[], 5, "false")]), 0));
    for _ in 0..2 {
        f.push(text("tried again", 0));
    }
    let h = harness(f.clone(), ledger(5_000_000)).await;
    let (out, _) = solve(&h, "req-5").await;
    assert_eq!(out.status, SolveStatus::Failed, "{out:?}");
    assert_eq!(out.nodes.len(), 2);
    assert!(out.nodes[0].replaced);
    assert_eq!(out.nodes[0].attempts.len(), 3);
    assert_eq!(out.nodes[1].id.as_str(), "a2");
    assert_eq!(
        out.nodes[1].attempts.len(),
        2,
        "opus/high then fable, then top"
    );
    assert!(out.detail.unwrap_or_default().contains("re-planning"));
}

#[tokio::test]
async fn cancelled_before_start_stops() {
    let f = fake();
    let h = harness(f.clone(), ledger(5_000_000)).await;
    let opts = SolveOpts::new(RequestId::new("req-6").unwrap());
    opts.cancel.cancel();
    let out = h
        .kernel
        .solve("x", &h.workdir, opts, &|_: Progress<'_>| {})
        .await
        .unwrap();
    assert_eq!(out.status, SolveStatus::Cancelled);
    assert!(f.requests().is_empty());
}

#[tokio::test]
async fn judge_decisions_are_logged_and_counted() {
    let f = fake();
    f.push(text(&plan(vec![node("a", &[], 1, "true")]), 100));
    f.push(text("ok", 10));
    let judge = Arc::new(aos_model::decide::FakeDecider::yes_with(
        "jev:test",
        0.9,
        MicroUsd(7),
    ));
    let h = harness_with(f, ledger(5_000_000), Some(judge.clone())).await;
    let (out, _) = solve(&h, "req-judge").await;
    assert!(out.verified, "{out:?}");
    assert_eq!(out.cost, MicroUsd(117));
    assert_eq!(out.nodes[0].attempts[0].cost, MicroUsd(17));
    let session = aos_core::SessionId::new("req-judge").unwrap();
    let events = h.log.read(&session, 0).await.unwrap();
    let decided: Vec<_> = events
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::Decided {
                question,
                backend,
                probability,
                cost,
                ..
            } => Some((question.clone(), backend.clone(), *probability, *cost)),
            _ => None,
        })
        .collect();
    assert_eq!(
        decided,
        [(
            "accept-1".to_owned(),
            "jev:test".to_owned(),
            0.9,
            MicroUsd(7)
        )]
    );
    assert_eq!(judge.questions().len(), 1);
}

fn decision(q: &Question, value: DecisionValue, p: f64, probs: &[(&str, f64)]) -> Decision {
    Decision {
        question: q.name.clone(),
        value,
        probability: p,
        probabilities: probs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), *v))
            .collect::<BTreeMap<_, _>>(),
        backend: "fake".into(),
        cost: MicroUsd(5),
    }
}

fn decider(next: (&'static str, f64), level: u8, level_p: f64) -> Arc<FakeDecider> {
    Arc::new(FakeDecider::new("fake", move |q| match q.name.as_str() {
        "next_step" => {
            let other = if next.0 == "replan" {
                "retry_higher"
            } else {
                "replan"
            };
            Ok(decision(
                q,
                DecisionValue::Choice(next.0.into()),
                next.1,
                &[(next.0, next.1), (other, 1.0 - next.1)],
            ))
        }
        "complexity" => Ok(decision(q, DecisionValue::Score(level - 1), level_p, &[])),
        other => panic!("unexpected question {other}"),
    }))
}

async fn decided(h: &Harness, request: &str) -> Vec<(String, String, serde_json::Value)> {
    let session = aos_core::SessionId::new(request).unwrap();
    h.log
        .read(&session, 0)
        .await
        .unwrap()
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::Decided {
                question, value, ..
            } => Some((
                e.node
                    .as_ref()
                    .map(|n| n.as_str().to_owned())
                    .unwrap_or_default(),
                question.clone(),
                value.clone(),
            )),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn replan_decision_replans_before_escalating() {
    let f = fake();
    f.push(text(&plan(vec![node("a", &[], 2, "false")]), 0));
    f.push(text("tried", 0));
    f.push(text(&plan(vec![node("a2", &[], 1, "true")]), 0));
    f.push(text("ok", 0));
    let d = decider(("replan", 0.8), 2, 0.9);
    let h = harness_decider(f.clone(), ledger(5_000_000), d.clone()).await;
    let (out, _) = solve(&h, "req-replan").await;
    assert!(out.verified, "{out:?}");
    assert_eq!(out.nodes.len(), 2);
    assert!(out.nodes[0].replaced);
    assert_eq!(out.nodes[0].attempts.len(), 1);
    assert!(out.nodes[1].passed);
    assert_eq!(out.cost, MicroUsd(15));
    let names: Vec<(String, String)> = decided(&h, "req-replan")
        .await
        .into_iter()
        .map(|(n, q, _)| (n, q))
        .collect();
    assert_eq!(
        names,
        [
            ("a".to_owned(), "complexity".to_owned()),
            ("a".to_owned(), "next_step".to_owned()),
            ("a2".to_owned(), "complexity".to_owned()),
        ]
    );
    let q = d
        .questions()
        .into_iter()
        .find(|q| q.name == "next_step")
        .unwrap();
    assert!(q.evidence.iter().any(|e| e.contains("$ false (failed)")));
    assert!(q.evidence.iter().any(|e| e.contains("do it")));
}

#[tokio::test]
async fn retry_higher_or_weak_replan_escalates() {
    for (choice, p) in [("retry_higher", 0.9), ("replan", 0.55)] {
        let f = fake();
        f.push(text(
            &plan(vec![node(
                "a",
                &[],
                2,
                "test -f marker || { touch marker; exit 1; }",
            )]),
            0,
        ));
        f.push(text("first try", 0));
        f.push(text("second try", 0));
        let h = harness_decider(f.clone(), ledger(5_000_000), decider((choice, p), 2, 0.9)).await;
        let (out, _) = solve(&h, "req-esc").await;
        assert!(out.verified, "{out:?}");
        assert_eq!(out.nodes.len(), 1);
        let attempts = &out.nodes[0].attempts;
        assert_eq!(attempts.len(), 2);
        assert_eq!(attempts[1].model, "claude-sonnet-5-5");
        assert_eq!(out.cost, MicroUsd(10));
        let d = decided(&h, "req-esc").await;
        assert_eq!(d[1].1, "next_step");
        assert_eq!(d[1].2["replan"], false);
    }
}

#[tokio::test]
async fn decider_error_keeps_todays_behaviour() {
    let f = fake();
    f.push(text(
        &plan(vec![node(
            "a",
            &[],
            2,
            "test -f marker || { touch marker; exit 1; }",
        )]),
        0,
    ));
    f.push(text("first try", 0));
    f.push(text("second try", 0));
    let d = Arc::new(FakeDecider::new("fake", |_| {
        Err(aos_model::Error::Busy("down".into()))
    }));
    let h = harness_decider(f, ledger(5_000_000), d).await;
    let (out, _) = solve(&h, "req-err").await;
    assert!(out.verified, "{out:?}");
    let attempts = &out.nodes[0].attempts;
    assert_eq!(
        (attempts[0].model.as_str(), attempts[0].effort),
        ("claude-haiku-5-5", Some(Effort::High))
    );
    assert_eq!(attempts[1].model, "claude-sonnet-5-5");
    assert_eq!(out.cost, MicroUsd(0));
    let d = decided(&h, "req-err").await;
    assert_eq!(d.len(), 2);
    assert_eq!(d[0].2["kind"], "error");
    assert_eq!(d[0].2["routed"], 2);
    assert_eq!(d[1].2["replan"], false);
}

#[tokio::test]
async fn complexity_check_only_raises() {
    let cases: [(u8, u8, f64, &str, Effort); 6] = [
        (1, 4, 0.8, "claude-opus-5-5", Effort::Medium),
        (1, 4, 0.5, "claude-haiku-5-5", Effort::Low),
        (1, 3, 0.68, "claude-haiku-5-5", Effort::Low),
        (1, 4, 0.79, "claude-haiku-5-5", Effort::Low),
        (1, 2, 0.99, "claude-haiku-5-5", Effort::Low),
        (3, 1, 0.99, "claude-sonnet-5-5", Effort::Medium),
    ];
    for (planner, level, p, model, effort) in cases {
        let f = fake();
        f.push(text(&plan(vec![node("a", &[], planner, "true")]), 0));
        f.push(text("ok", 0));
        let h = harness_decider(f, ledger(5_000_000), decider(("replan", 0.0), level, p)).await;
        let (out, _) = solve(&h, "req-cx").await;
        assert!(out.verified, "{out:?}");
        let a = &out.nodes[0].attempts[0];
        assert_eq!(
            (a.model.as_str(), a.effort),
            (model, Some(effort)),
            "{planner} {level} {p}"
        );
        let d = decided(&h, "req-cx").await;
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].2["planner"], planner);
        assert_eq!(d[0].2["decided"], level);
    }
}

#[tokio::test]
async fn complexity_check_skips_high_planner_values() {
    let f = fake();
    f.push(text(&plan(vec![node("a", &[], 4, "true")]), 0));
    f.push(text("ok", 0));
    let d = decider(("replan", 0.0), 5, 0.99);
    let h = harness_decider(f, ledger(5_000_000), d.clone()).await;
    let (out, _) = solve(&h, "req-cx4").await;
    assert!(out.verified, "{out:?}");
    assert!(d.questions().is_empty());
}

#[tokio::test]
async fn next_step_not_asked_once_replan_is_used() {
    let f = fake();
    f.push(text(&plan(vec![node("a", &[], 2, "false")]), 0));
    f.push(text("tried", 0));
    f.push(text(&plan(vec![node("a2", &[], 1, "false")]), 0));
    for _ in 0..3 {
        f.push(text("tried again", 0));
    }
    let d = decider(("replan", 0.9), 1, 0.9);
    let h = harness_decider(f, ledger(5_000_000), d.clone()).await;
    let (out, _) = solve(&h, "req-once").await;
    assert_eq!(out.status, SolveStatus::Failed, "{out:?}");
    assert_eq!(out.nodes[1].attempts.len(), 3);
    let asked = d
        .questions()
        .iter()
        .filter(|q| q.name == "next_step")
        .count();
    assert_eq!(asked, 1);
}

struct PendingDecider;
impl aos_model::Decider for PendingDecider {
    fn decide<'a>(
        &'a self,
        _q: &'a aos_model::Question,
    ) -> BoxFuture<'a, aos_model::Result<aos_model::Decision>> {
        Box::pin(std::future::pending())
    }
    fn name(&self) -> &str {
        "pending"
    }
}

#[tokio::test]
async fn cancel_during_complexity_question_returns_cancelled() {
    let f = fake();
    f.push(text(&plan(vec![node("a", &[], 1, "true")]), 0));
    let h = harness_decider(f.clone(), ledger(5_000_000), Arc::new(PendingDecider)).await;
    let opts = SolveOpts::new(RequestId::new("req-cx-cancel").unwrap());
    let token = opts.cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        token.cancel();
    });
    let out = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        h.kernel
            .solve("build the thing", &h.workdir, opts, &|_: Progress<'_>| {}),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(out.status, SolveStatus::Cancelled);
    assert!(!out.verified);
}

#[tokio::test]
async fn advisor_rung_sends_the_advisor_model() {
    let f = fake();
    f.push(text(&plan(vec![node("a", &[], 4, "true")]), 0));
    f.push(text("done", 0));
    let h = build(f.clone(), ledger(5_000_000), None, None, true).await;
    let (out, _) = solve(&h, "req-adv").await;
    assert!(out.verified, "{out:?}");
    let reqs = f.requests();
    assert_eq!(reqs[1].model.model, "claude-sonnet-5-5");
    assert_eq!(
        reqs[1].advisor.as_ref().map(|a| a.model.as_str()),
        Some("claude-opus-5-5")
    );
    assert!(reqs[0].advisor.is_none());
}

async fn request_events(h: &Harness, request: &str) -> Vec<aos_core::Event> {
    let session = aos_core::SessionId::new(request).unwrap();
    h.log.read(&session, 0).await.unwrap()
}

#[tokio::test]
async fn rebuilt_outcome_equals_live_for_a_verified_run() {
    let f = fake();
    f.push(text(
        &plan(vec![
            node("a", &[], 1, "true"),
            node("b", &["a"], 3, "true"),
        ]),
        100,
    ));
    f.push(text("done a", 10));
    f.push(text("done b", 20));
    let judge = Arc::new(FakeDecider::yes_with("jev:test", 0.9, MicroUsd(7)));
    let h = harness_with(f, ledger(5_000_000), Some(judge)).await;
    let (out, _) = solve(&h, "req-rb1").await;
    assert!(out.verified, "{out:?}");
    let events = request_events(&h, "req-rb1").await;
    assert_eq!(
        aos_kernel::outcome_from_events(&RequestId::new("req-rb1").unwrap(), &events),
        out
    );
}

#[tokio::test]
async fn rebuilt_outcome_equals_live_for_an_escalated_run() {
    let f = fake();
    f.push(text(
        &plan(vec![node(
            "a",
            &[],
            2,
            "test -f marker || { touch marker; exit 1; }",
        )]),
        30,
    ));
    f.push(text("first try", 11));
    f.push(text("second try", 12));
    let h = harness(f, ledger(5_000_000)).await;
    let (out, _) = solve(&h, "req-rb2").await;
    assert!(out.verified && out.nodes[0].attempts.len() == 2, "{out:?}");
    let events = request_events(&h, "req-rb2").await;
    assert_eq!(
        aos_kernel::outcome_from_events(&RequestId::new("req-rb2").unwrap(), &events),
        out
    );
}

#[tokio::test]
async fn rebuilt_outcome_equals_live_for_a_failed_replanned_run() {
    let f = fake();
    f.push(text(&plan(vec![node("a", &[], 4, "false")]), 5));
    for _ in 0..3 {
        f.push(text("tried", 3));
    }
    f.push(text(&plan(vec![node("a2", &[], 5, "false")]), 9));
    for _ in 0..2 {
        f.push(text("tried again", 4));
    }
    let h = harness(f, ledger(5_000_000)).await;
    let (out, _) = solve(&h, "req-rb3").await;
    assert_eq!(out.status, SolveStatus::Failed, "{out:?}");
    assert!(out.nodes[0].replaced && out.cost.0 > 0);
    let events = request_events(&h, "req-rb3").await;
    assert_eq!(
        aos_kernel::outcome_from_events(&RequestId::new("req-rb3").unwrap(), &events),
        out
    );
}

#[tokio::test]
async fn rebuilt_outcome_equals_live_with_kernel_decisions() {
    let f = fake();
    f.push(text(&plan(vec![node("a", &[], 1, "false")]), 100));
    for _ in 0..3 {
        f.push(text("tried", 10));
    }
    f.push(text(&plan(vec![node("a2", &[], 1, "true")]), 50));
    f.push(text("ok", 10));
    let d = decider(("retry_higher", 0.9), 1, 0.9);
    let h = harness_decider(f, ledger(5_000_000), d).await;
    let (out, _) = solve(&h, "req-rb4").await;
    let events = request_events(&h, "req-rb4").await;
    assert!(
        events
            .iter()
            .any(|e| matches!(e.kind, EventKind::Decided { .. }))
    );
    assert_eq!(
        aos_kernel::outcome_from_events(&RequestId::new("req-rb4").unwrap(), &events),
        out
    );
}

#[tokio::test]
async fn rebuilt_outcome_without_run_ended_is_interrupted() {
    let f = fake();
    f.push(text(&plan(vec![node("a", &[], 1, "true")]), 100));
    f.push(text("ok", 10));
    let h = harness(f, ledger(5_000_000)).await;
    let (out, _) = solve(&h, "req-rb5").await;
    let mut events = request_events(&h, "req-rb5").await;
    events.pop();
    let rebuilt = aos_kernel::outcome_from_events(&RequestId::new("req-rb5").unwrap(), &events);
    assert_eq!(rebuilt.status, SolveStatus::Failed);
    assert_eq!(rebuilt.detail.as_deref(), Some("interrupted"));
    assert!(!rebuilt.verified);
    assert_eq!(rebuilt.nodes, out.nodes);
    assert_eq!(rebuilt.cost, out.cost);
}

fn first_task_text(f: &FakeProvider) -> String {
    let req = &f.requests()[1];
    let Part::Text { text } = &req.messages[0].parts[0] else {
        panic!("expected text");
    };
    text.clone()
}

fn write_cargo_project(h: &Harness) {
    let root = std::path::Path::new(&h.workdir);
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"gated\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(root.join("src/lib.rs"), "pub fn   f( )  {  }\n").unwrap();
}

async fn solve_gate(h: &Harness, request: &str, rust_gate: bool) -> SolveOutcome {
    let mut opts = SolveOpts::new(RequestId::new(request).unwrap());
    opts.rust_gate = rust_gate;
    h.kernel
        .solve("build the thing", &h.workdir, opts, &|_| {})
        .await
        .unwrap()
}

#[tokio::test]
async fn rust_gate_appends_commands_and_formats_before_verify() {
    let f = fake();
    f.push(text(&plan(vec![node("a", &[], 1, "true")]), 0));
    f.push(text("ok", 0));
    let h = harness(f.clone(), ledger(5_000_000)).await;
    write_cargo_project(&h);
    let out = solve_gate(&h, "req-rg1", true).await;
    assert!(out.verified, "{out:?}");
    let t = first_task_text(&f);
    assert!(t.contains("- cargo fmt --check\n"), "{t}");
    assert!(
        t.contains("- cargo clippy --all-targets -- -D warnings\n"),
        "{t}"
    );
    let src = std::fs::read_to_string(std::path::Path::new(&h.workdir).join("src/lib.rs")).unwrap();
    assert_eq!(src, "pub fn f() {}\n");
}

#[tokio::test]
async fn rust_gate_skips_non_cargo_workdir() {
    let f = fake();
    f.push(text(&plan(vec![node("a", &[], 1, "true")]), 0));
    f.push(text("ok", 0));
    let h = harness(f.clone(), ledger(5_000_000)).await;
    let out = solve_gate(&h, "req-rg2", true).await;
    assert!(out.verified, "{out:?}");
    assert!(!first_task_text(&f).contains("cargo"));
}

#[tokio::test]
async fn rust_gate_does_not_duplicate_equivalent_commands() {
    let f = fake();
    let mut n = node("a", &[], 1, "true");
    n["verify"] = json!([
        "cargo fmt --all -- --check",
        "cargo clippy --workspace --all-targets -- -D warnings"
    ]);
    f.push(text(&plan(vec![n]), 0));
    f.push(text("ok", 0));
    let h = harness(f.clone(), ledger(5_000_000)).await;
    write_cargo_project(&h);
    let out = solve_gate(&h, "req-rg3", true).await;
    assert!(out.verified, "{out:?}");
    let t = first_task_text(&f);
    assert_eq!(t.matches("cargo fmt").count(), 1, "{t}");
    assert_eq!(t.matches("cargo clippy").count(), 1, "{t}");
}

#[tokio::test]
async fn rust_gate_off_leaves_commands_and_files_alone() {
    let f = fake();
    f.push(text(&plan(vec![node("a", &[], 1, "true")]), 0));
    f.push(text("ok", 0));
    let h = harness(f.clone(), ledger(5_000_000)).await;
    write_cargo_project(&h);
    let out = solve_gate(&h, "req-rg4", false).await;
    assert!(out.verified, "{out:?}");
    assert!(!first_task_text(&f).contains("cargo"));
    let src = std::fs::read_to_string(std::path::Path::new(&h.workdir).join("src/lib.rs")).unwrap();
    assert_eq!(src, "pub fn   f( )  {  }\n");
}

async fn recorded(h: &Harness, request: &str) -> Vec<EventKind> {
    request_events(h, request)
        .await
        .into_iter()
        .map(|e| e.kind)
        .filter(|k| matches!(k, EventKind::AttemptRecorded { .. }))
        .collect()
}

#[tokio::test]
async fn attempt_recorded_carries_the_routing_bucket() {
    let f = fake();
    f.push(text(&plan(vec![node("a", &[], 1, "true")]), 0));
    f.push(text("ok", 0));
    let h = harness_decider(f, ledger(5_000_000), decider(("replan", 0.0), 4, 0.9)).await;
    let (out, _) = solve(&h, "req-bucket").await;
    assert!(out.verified, "{out:?}");
    let events = recorded(&h, "req-bucket").await;
    let [
        EventKind::AttemptRecorded {
            kind,
            planned_complexity,
            complexity,
            advisor,
            interrupted,
            ..
        },
    ] = events.as_slice()
    else {
        panic!("{events:?}");
    };
    assert_eq!((*planned_complexity, *complexity), (1, 4));
    assert!(!kind.is_empty());
    assert_eq!(*advisor, None);
    assert!(!interrupted);
}

#[tokio::test]
async fn budget_stop_marks_the_attempt_interrupted() {
    let f = fake();
    f.push(text(&plan(vec![node("a", &[], 1, "false")]), 500));
    f.push(text("tried", 600));
    let l = ledger(1500);
    let metered = Arc::new(Metered {
        inner: f.clone(),
        ledger: l.clone(),
        worst: MicroUsd(1000),
    });
    let h = harness(metered, l).await;
    let (out, _) = solve_cheap(&h, "req-int").await;
    assert_eq!(out.status, SolveStatus::BudgetExceeded, "{out:?}");
    let events = recorded(&h, "req-int").await;
    let flags: Vec<bool> = events
        .iter()
        .map(|k| {
            matches!(
                k,
                EventKind::AttemptRecorded {
                    interrupted: true,
                    ..
                }
            )
        })
        .collect();
    assert_eq!(flags.first(), Some(&false));
    assert_eq!(flags.last(), Some(&true));
}

fn choice(tier: Tier, effort: Effort, advisor: Option<Tier>) -> ModelChoice {
    ModelChoice {
        tier,
        effort,
        advisor,
    }
}

#[test]
fn attempt_cap_is_computed_per_rung() {
    let mut opts = SolveOpts::new(RequestId::new("req-cap").unwrap());
    opts.attempt_input_tokens = 20_000;
    opts.context_budgets = no_context_budget();
    let rich = MicroUsd(5_000_000);
    let provider = fake();
    let priced: Option<&dyn ModelProvider> = Some(&*provider);
    let cap =
        |c: ModelChoice, remaining: MicroUsd| aos_kernel::attempt_cap(&opts, priced, &c, remaining);
    assert_eq!(
        aos_kernel::default_expected_cost(&choice(Tier::Sonnet, Effort::Low, Some(Tier::Opus))),
        MicroUsd(150_000)
    );
    assert_eq!(
        cap(choice(Tier::Haiku, Effort::Low, None), rich),
        MicroUsd(36_000)
    );
    assert_eq!(
        cap(choice(Tier::Sonnet, Effort::Low, None), rich),
        MicroUsd(150_000)
    );
    assert_eq!(
        cap(choice(Tier::Opus, Effort::High, None), rich),
        MicroUsd(300_000)
    );
    assert_eq!(
        cap(choice(Tier::Sonnet, Effort::Medium, Some(Tier::Opus)), rich),
        MicroUsd(450_000)
    );
    assert_eq!(
        cap(choice(Tier::Fable, Effort::High, None), MicroUsd(700)),
        MicroUsd(700)
    );
}

#[test]
fn worst_case_single_call_comes_from_the_provider() {
    let provider = fake();
    let priced: Option<&dyn ModelProvider> = Some(&*provider);
    let plain = choice(Tier::Haiku, Effort::Low, None);
    let advised = choice(Tier::Sonnet, Effort::Low, Some(Tier::Opus));
    assert_eq!(
        aos_kernel::worst_case_single_call(priced, &plain, 20_000, 16_000),
        MicroUsd(36_000)
    );
    assert_eq!(
        aos_kernel::worst_case_single_call(priced, &advised, 20_000, 16_000),
        MicroUsd(72_000)
    );
    assert_eq!(
        aos_kernel::worst_case_single_call(None, &plain, 20_000, 16_000),
        MicroUsd(0)
    );
}

#[test]
fn attempt_cap_without_a_provider_is_the_expected_cost_part_only() {
    let opts = SolveOpts::new(RequestId::new("req-nop").unwrap());
    let c = choice(Tier::Haiku, Effort::Low, None);
    assert_eq!(
        aos_kernel::attempt_cap(&opts, None, &c, MicroUsd(5_000_000)),
        MicroUsd(30_000)
    );
}

fn tight_for_low_effort(c: &ModelChoice) -> MicroUsd {
    if c.effort == Effort::Low {
        MicroUsd(500)
    } else {
        MicroUsd(50_000)
    }
}

#[tokio::test]
async fn attempt_over_its_own_cap_fails_and_the_next_rung_runs() {
    let f = fake();
    f.push(text(
        &plan(vec![node(
            "a",
            &[],
            1,
            "test -f once || { touch once; exit 1; }",
        )]),
        0,
    ));
    f.push(text("second rung", 100));
    let l = ledger(5_000_000);
    let metered = Arc::new(Metered {
        inner: f.clone(),
        ledger: l.clone(),
        worst: MicroUsd(1000),
    });
    let h = harness(metered, l.clone()).await;
    let mut opts = SolveOpts::new(RequestId::new("req-own").unwrap());
    opts.expected_cost = tight_for_low_effort;
    opts.attempt_multiplier = 1;
    opts.attempt_input_tokens = 0;
    opts.context_budgets = no_context_budget();
    opts.max_output_tokens = 1;
    let out = h
        .kernel
        .solve("build the thing", &h.workdir, opts, &|_| {})
        .await
        .unwrap();
    assert!(out.verified, "{out:?}");
    assert_eq!(out.status, SolveStatus::Verified);
    let attempts = &out.nodes[0].attempts;
    assert_eq!(attempts.len(), 2);
    assert!(!attempts[0].passed && attempts[1].passed);
    assert!(
        attempts[0].reason.starts_with(
            "attempt budget exceeded ($0.0000 of $0.0005); verify command `test -f once"
        ),
        "{}",
        attempts[0].reason
    );
    assert_eq!(attempts[1].model, "claude-haiku-5-5");
    assert_eq!(attempts[1].effort, Some(Effort::High));
    let events = recorded(&h, "req-own").await;
    let facts: Vec<(bool, bool, u64)> = events
        .iter()
        .filter_map(|k| match k {
            EventKind::AttemptRecorded {
                passed,
                interrupted,
                budget,
                ..
            } => Some((*passed, *interrupted, budget.0)),
            _ => None,
        })
        .collect();
    assert_eq!(facts, [(false, false, 500), (true, false, 50_000)]);
    assert_eq!(l.charged(), MicroUsd(100));
}

fn own_cap_opts(request: &str) -> SolveOpts {
    let mut opts = SolveOpts::new(RequestId::new(request).unwrap());
    opts.expected_cost = tight_for_low_effort;
    opts.attempt_multiplier = 1;
    opts.attempt_input_tokens = 0;
    opts.context_budgets = no_context_budget();
    opts.max_output_tokens = 1;
    opts
}

fn attempt_facts(events: &[EventKind]) -> Vec<(bool, bool, u64)> {
    events
        .iter()
        .filter_map(|k| match k {
            EventKind::AttemptRecorded {
                passed,
                interrupted,
                budget,
                ..
            } => Some((*passed, *interrupted, budget.0)),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn budget_stopped_attempt_whose_verify_passes_is_verified() {
    let f = fake();
    f.push(text(&plan(vec![node("a", &[], 1, "true")]), 0));
    let l = ledger(5_000_000);
    let metered = Arc::new(Metered {
        inner: f.clone(),
        ledger: l.clone(),
        worst: MicroUsd(1000),
    });
    let h = harness(metered, l.clone()).await;
    let out = h
        .kernel
        .solve(
            "build the thing",
            &h.workdir,
            own_cap_opts("req-own-ok"),
            &|_| {},
        )
        .await
        .unwrap();
    assert!(out.verified, "{out:?}");
    assert_eq!(out.status, SolveStatus::Verified);
    let attempts = &out.nodes[0].attempts;
    assert_eq!(attempts.len(), 1);
    assert!(attempts[0].passed);
    assert_eq!(
        attempts[0].reason,
        "attempt budget exceeded ($0.0000 of $0.0005); verify passed"
    );
    let events = recorded(&h, "req-own-ok").await;
    assert_eq!(attempt_facts(&events), [(true, false, 500)]);
    assert_eq!(l.charged(), MicroUsd(0));
}

#[tokio::test]
async fn request_cap_stop_whose_verify_passes_is_verified() {
    let f = fake();
    f.push(text(&plan(vec![node("a", &[], 1, "true")]), 500));
    let l = ledger(1400);
    let metered = Arc::new(Metered {
        inner: f.clone(),
        ledger: l.clone(),
        worst: MicroUsd(1000),
    });
    let h = harness(metered, l).await;
    let (out, _) = solve_cheap(&h, "req-req-ok").await;
    assert!(out.verified, "{out:?}");
    let attempts = &out.nodes[0].attempts;
    assert_eq!(attempts.len(), 1);
    assert_eq!(
        attempts[0].reason,
        "the request spend cap was reached during an attempt; verify passed"
    );
    let events = recorded(&h, "req-req-ok").await;
    let facts = attempt_facts(&events);
    assert_eq!(facts.len(), 1);
    assert!(facts[0].0 && !facts[0].1);
}

#[tokio::test]
async fn judge_skipped_for_budget_after_a_budget_stop_is_not_verified() {
    let f = fake();
    f.push(text(&plan(vec![node("a", &[], 1, "true")]), 0));
    f.push(text("second rung", 100));
    f.push(text("third rung", 100));
    let l = ledger(5_000_000);
    let metered = Arc::new(Metered {
        inner: f.clone(),
        ledger: l.clone(),
        worst: MicroUsd(1000),
    });
    let poor: Arc<dyn aos_model::Decider> = Arc::new(FakeDecider::new("poor", |_| {
        Err(aos_model::Error::Spend(
            aos_model::SpendError::BudgetExceeded {
                cap: MicroUsd(1),
                spent: MicroUsd(1),
                requested: MicroUsd(1),
            },
        ))
    }));
    let h = harness_with(metered, l, Some(poor)).await;
    let mut opts = own_cap_opts("req-own-judge");
    opts.replan = false;
    let out = h
        .kernel
        .solve("build the thing", &h.workdir, opts, &|_| {})
        .await
        .unwrap();
    assert!(!out.verified, "{out:?}");
    let attempts = &out.nodes[0].attempts;
    assert!(attempts.len() > 1, "{attempts:?}");
    assert!(!attempts[0].passed);
    assert_eq!(
        attempts[0].reason,
        "attempt budget exceeded ($0.0000 of $0.0005); verify commands passed; judge skipped: budget"
    );
}

#[tokio::test]
async fn request_cap_inside_a_roomy_attempt_cap_still_ends_the_request() {
    let f = fake();
    f.push(text(&plan(vec![node("a", &[], 1, "false")]), 0));
    f.push(text("tried", 600));
    let l = ledger(1500);
    let metered = Arc::new(Metered {
        inner: f.clone(),
        ledger: l.clone(),
        worst: MicroUsd(1000),
    });
    let h = harness(metered, l).await;
    let (out, _) = solve_cheap(&h, "req-roomy").await;
    assert_eq!(out.status, SolveStatus::BudgetExceeded, "{out:?}");
    let events = recorded(&h, "req-roomy").await;
    let last = events.last().unwrap();
    assert!(matches!(
        last,
        EventKind::AttemptRecorded {
            interrupted: true,
            ..
        }
    ));
}

fn routed_events(events: Vec<aos_core::Event>) -> Vec<(String, MicroUsd, u32)> {
    events
        .into_iter()
        .filter_map(|e| match e.kind {
            EventKind::NodeRouted {
                source,
                expected_cost,
                observations,
                ..
            } => Some((source, expected_cost, observations)),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn node_routed_carries_the_policy_source() {
    let f = fake();
    f.push(text(&plan(vec![node("a", &[], 1, "true")]), 0));
    f.push(text("ok", 0));
    let h = harness(f, ledger(5_000_000)).await;
    let (out, _) = solve(&h, "req-src-policy").await;
    assert!(out.verified);
    let routed = routed_events(request_events(&h, "req-src-policy").await);
    assert_eq!(routed, [("policy".to_owned(), MicroUsd(10_000), 0)]);
}

#[tokio::test]
async fn node_routed_carries_the_stats_source() {
    let f = fake();
    f.push(text(&plan(vec![node("a", &[], 3, "true")]), 0));
    f.push(text("ok", 0));
    let caps_provider = f.clone();
    let policy = PolicyRouter::new(
        move |m| caps_provider.capabilities(m).is_some(),
        |_, _| false,
    );
    let rung = aos_core::RungKey {
        tier: Tier::Haiku,
        effort: Effort::High,
        advisor: None,
    };
    let stats = vec![aos_core::BucketStats {
        kind: "other".into(),
        complexity: 3,
        rung,
        n: 20,
        passed: 20,
        cost_sum: MicroUsd(60_000),
    }];
    let router = aos_router::StatsRouter::new(
        policy,
        stats,
        aos_router::StatsConfig::new(Arc::new(|| 0.99)),
    );
    let h = build_routed(
        f,
        ledger(5_000_000),
        None,
        None,
        false,
        Some(Arc::new(router)),
        None,
    )
    .await;
    let (out, _) = solve(&h, "req-src-stats").await;
    assert!(out.verified, "{out:?}");
    assert_eq!(out.nodes[0].attempts[0].model, "claude-haiku-5-5");
    assert_eq!(out.nodes[0].attempts[0].effort, Some(Effort::High));
    let routed = routed_events(request_events(&h, "req-src-stats").await);
    assert_eq!(routed, [("stats".to_owned(), MicroUsd(3_000), 20)]);
}

struct Unpriced(Arc<FakeProvider>);

impl ModelProvider for Unpriced {
    fn provider(&self) -> &ProviderId {
        self.0.provider()
    }

    fn capabilities(&self, model: &str) -> Option<ModelCapabilities> {
        self.0.capabilities(model)
    }

    fn send(&self, request: ChatRequest) -> BoxFuture<'_, aos_model::Result<ChatResponse>> {
        self.0.send(request)
    }

    fn count_tokens(&self, request: ChatRequest) -> BoxFuture<'_, aos_model::Result<u64>> {
        self.0.count_tokens(request)
    }

    fn worst_case_cost(&self, _: &str, _: u64, _: u32, _: Option<&str>) -> Option<MicroUsd> {
        None
    }
}

fn sources(events: Vec<aos_core::Event>) -> Vec<(String, Option<ModelChoice>)> {
    events
        .into_iter()
        .filter_map(|e| match e.kind {
            EventKind::NodeRouted { source, choice, .. } => Some((source, choice)),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn escalation_skips_a_rung_whose_worst_call_exceeds_the_remaining_budget() {
    let f = fake();
    f.push(text(
        &plan(vec![node(
            "a",
            &[],
            3,
            "test -f marker || { touch marker; exit 1; }",
        )]),
        0,
    ));
    f.push(text("first try", 0));
    f.push(text("second try", 0));
    let h = build(f.clone(), ledger(30_000), None, None, true).await;
    let (out, _) = solve_at_input(&h, "req-fit-esc", 20_000).await;
    assert!(out.verified, "{out:?}");
    let reqs = f.requests();
    assert_eq!(reqs[1].model.model, "claude-sonnet-5-5");
    assert_eq!(reqs[2].model.model, "claude-opus-5-5");
    assert!(reqs[2].advisor.is_none());
    let routed = sources(request_events(&h, "req-fit-esc").await);
    let used: Vec<(&str, Tier, bool)> = routed
        .iter()
        .map(|(s, c)| {
            let c = c.unwrap();
            (s.as_str(), c.tier, c.advisor.is_some())
        })
        .collect();
    assert_eq!(
        used,
        [
            ("policy", Tier::Sonnet, false),
            ("budget", Tier::Opus, false)
        ]
    );
}

#[tokio::test]
async fn first_route_skips_an_unaffordable_start_rung() {
    let f = fake();
    f.push(text(&plan(vec![node("a", &[], 4, "true")]), 0));
    f.push(text("done", 0));
    let h = build(f.clone(), ledger(30_000), None, None, true).await;
    let (out, _) = solve_at_input(&h, "req-fit-first", 20_000).await;
    assert!(out.verified, "{out:?}");
    let reqs = f.requests();
    assert_eq!(reqs[1].model.model, "claude-opus-5-5");
    assert!(reqs[1].advisor.is_none());
    let routed = sources(request_events(&h, "req-fit-first").await);
    assert_eq!(routed.len(), 1);
    assert_eq!(routed[0].0, "budget");
}

#[tokio::test]
async fn nothing_that_fits_ends_the_request_on_the_budget() {
    let f = fake();
    f.push(text(&plan(vec![node("a", &[], 1, "true")]), 0));
    f.push(text("never sent", 0));
    let h = build(f.clone(), ledger(20_000), None, None, true).await;
    let (out, _) = solve_at_input(&h, "req-fit-none", 20_000).await;
    assert_eq!(out.status, SolveStatus::BudgetExceeded, "{out:?}");
    assert!(!out.verified);
    assert_eq!(f.requests().len(), 1);
    assert!(out.nodes[0].attempts.is_empty());
}

#[tokio::test]
async fn rung_fits_when_its_floor_call_fits_though_the_full_call_does_not() {
    let f = fake();
    f.push(text(&plan(vec![node("a", &[], 3, "true")]), 0));
    f.push(text("done", 0));
    let h = build(f.clone(), ledger(25_000), None, None, true).await;
    let (out, _) = solve_at_input(&h, "req-fit-floor", 20_000).await;
    assert!(out.verified, "{out:?}");
    assert_eq!(f.requests()[1].model.model, "claude-sonnet-5-5");
    let routed = sources(request_events(&h, "req-fit-floor").await);
    assert_eq!(routed[0].0, "policy");
}

#[tokio::test]
async fn unknown_pricing_does_not_skip_any_rung() {
    let f = fake();
    f.push(text(&plan(vec![node("a", &[], 4, "true")]), 0));
    f.push(text("done", 0));
    let h = build(
        Arc::new(Unpriced(f.clone())),
        ledger(30_000),
        None,
        None,
        true,
    )
    .await;
    let (out, _) = solve(&h, "req-fit-nopricing").await;
    assert!(out.verified, "{out:?}");
    let reqs = f.requests();
    assert_eq!(reqs[1].model.model, "claude-sonnet-5-5");
    assert!(reqs[1].advisor.is_some());
    let routed = sources(request_events(&h, "req-fit-nopricing").await);
    assert_eq!(routed[0].0, "policy");
}

async fn follow_up(h: &Harness, request: &str, msg: &str) -> aos_kernel::Result<SolveOutcome> {
    let mut opts = SolveOpts::new(RequestId::new(request).unwrap());
    opts.attempt_input_tokens = 0;
    opts.context_budgets = no_context_budget();
    opts.max_output_tokens = 1;
    h.kernel.follow_up(msg, &h.workdir, opts, &|_| {}).await
}

fn planner_text(f: &FakeProvider, index: usize) -> String {
    let Part::Text { text } = &f.requests()[index].messages[0].parts[0] else {
        panic!("expected text");
    };
    text.clone()
}

#[tokio::test]
async fn follow_up_after_a_verified_request_runs_a_new_round_in_the_same_session() {
    let f = fake();
    f.push(text(&plan(vec![node("a", &[], 1, "true")]), 100));
    f.push(text("done a", 10));
    let l = ledger(5_000_000);
    let h = harness(f.clone(), l.clone()).await;
    let (first, _) = solve_cheap(&h, "req-fu1").await;
    assert!(first.verified && first.cost == MicroUsd(110));
    f.push(text(&plan(vec![node("b", &["a"], 1, "true")]), 50));
    f.push(text("done b", 20));
    let out = follow_up(&h, "req-fu1", "also add b").await.unwrap();
    assert_eq!(out.status, SolveStatus::Verified, "{out:?}");
    assert!(out.verified);
    assert_eq!(out.cost, MicroUsd(180));
    assert_eq!(l.charged(), MicroUsd(110));
    let ids: Vec<&str> = out.nodes.iter().map(|n| n.id.as_str()).collect();
    assert_eq!(ids, ["a", "b"]);
    assert_eq!(out.nodes[1].attempts[0].session.as_str(), "req-fu1-b-1");
    let asked = planner_text(&f, 2);
    assert!(
        asked.contains("Original request:\nbuild the thing"),
        "{asked}"
    );
    assert!(asked.contains("- a: node a (passed)"), "{asked}");
    assert!(asked.contains("Follow-up request"), "{asked}");
    assert!(asked.contains("also add b"), "{asked}");
    let events = request_events(&h, "req-fu1").await;
    assert!(events.iter().enumerate().all(|(i, e)| e.seq == i as u64));
    let kinds: Vec<&str> = events
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::RequestReceived { .. } => Some("received"),
            EventKind::FollowUpReceived { .. } => Some("follow_up"),
            EventKind::Planned { .. } => Some("planned"),
            EventKind::RunEnded { .. } => Some("ended"),
            _ => None,
        })
        .collect();
    assert_eq!(
        kinds,
        [
            "received",
            "planned",
            "ended",
            "follow_up",
            "planned",
            "ended"
        ]
    );
    assert_eq!(
        aos_kernel::outcome_from_events(&RequestId::new("req-fu1").unwrap(), &events),
        out
    );
}

#[tokio::test]
async fn follow_up_after_a_failed_request_replaces_the_failed_nodes() {
    let f = fake();
    let h = harness(f.clone(), ledger(5_000_000)).await;
    failed_request(&f, &h, "req-fu2").await;
    f.push(text(&plan(vec![node("c", &[], 1, "true")]), 0));
    f.push(text("ok", 1));
    let out = follow_up(&h, "req-fu2", "try it another way")
        .await
        .unwrap();
    assert!(out.verified, "{out:?}");
    assert_eq!(out.detail, None);
    assert!(out.nodes[0].replaced && out.nodes[1].replaced);
    assert!(out.nodes[2].passed && !out.nodes[2].replaced);
    assert_eq!(out.counted().count(), 1);
    let events = request_events(&h, "req-fu2").await;
    assert_eq!(
        aos_kernel::outcome_from_events(&RequestId::new("req-fu2").unwrap(), &events),
        out
    );
}

async fn failed_request(f: &FakeProvider, h: &Harness, request: &str) {
    f.push(text(&plan(vec![node("a", &[], 4, "false")]), 0));
    for _ in 0..3 {
        f.push(text("tried", 1));
    }
    f.push(text(&plan(vec![node("a2", &[], 5, "false")]), 0));
    for _ in 0..2 {
        f.push(text("tried again", 1));
    }
    let (first, _) = solve(h, request).await;
    assert_eq!(first.status, SolveStatus::Failed);
}

#[tokio::test]
async fn follow_up_plan_reusing_an_earlier_id_is_an_invalid_plan() {
    let f = fake();
    let h = harness(f.clone(), ledger(5_000_000)).await;
    failed_request(&f, &h, "req-fu3").await;
    let before = f.requests().len();
    f.push(text(&plan(vec![node("a", &[], 1, "true")]), 7));
    let out = follow_up(&h, "req-fu3", "more").await.unwrap();
    assert_eq!(out.status, SolveStatus::Failed, "{out:?}");
    assert!(!out.verified);
    let detail = out.detail.clone().unwrap_or_default();
    assert!(detail.contains("invalid plan"), "{detail}");
    assert!(detail.contains("duplicate node id a"), "{detail}");
    assert_eq!(f.requests().len(), before + 1);
    let events = request_events(&h, "req-fu3").await;
    assert!(matches!(
        events[events.len() - 2].kind,
        EventKind::Planned {
            accepted: false,
            ..
        }
    ));
    assert_eq!(
        aos_kernel::outcome_from_events(&RequestId::new("req-fu3").unwrap(), &events),
        out
    );
}

#[tokio::test]
async fn follow_up_refuses_unknown_and_unfinished_requests() {
    let f = fake();
    let h = harness(f.clone(), ledger(5_000_000)).await;
    let err = follow_up(&h, "req-none", "x").await.unwrap_err();
    assert!(
        matches!(err, aos_kernel::Error::RequestNotFound(_)),
        "{err}"
    );
    h.log
        .append(vec![aos_core::Event {
            session: aos_core::SessionId::new("req-open").unwrap(),
            seq: 0,
            at_unix_ms: 1,
            node: None,
            kind: EventKind::RequestReceived {
                request: RequestId::new("req-open").unwrap(),
                text: "t".into(),
                workdir: h.workdir.clone(),
            },
        }])
        .await
        .unwrap();
    let err = follow_up(&h, "req-open", "x").await.unwrap_err();
    assert!(
        matches!(err, aos_kernel::Error::RequestNotEnded(_)),
        "{err}"
    );
    assert!(f.requests().is_empty());
}

#[tokio::test]
async fn follow_up_whose_earlier_cost_exceeds_the_cap_ends_on_the_budget() {
    let f = fake();
    f.push(text(&plan(vec![node("a", &[], 1, "true")]), 100));
    f.push(text("done a", 10));
    let h = harness(f.clone(), ledger(100)).await;
    let (first, _) = solve_cheap(&h, "req-fu4").await;
    assert!(first.verified && first.cost == MicroUsd(110));
    let out = follow_up(&h, "req-fu4", "more").await.unwrap();
    assert_eq!(out.status, SolveStatus::BudgetExceeded, "{out:?}");
    assert_eq!(f.requests().len(), 2);
    let events = request_events(&h, "req-fu4").await;
    assert_eq!(
        aos_kernel::outcome_from_events(&RequestId::new("req-fu4").unwrap(), &events),
        out
    );
}

#[tokio::test]
async fn request_received_carries_the_workdir() {
    let f = fake();
    f.push(text(&plan(vec![node("a", &[], 1, "true")]), 0));
    f.push(text("done a", 0));
    let h = harness(f, ledger(5_000_000)).await;
    solve_cheap(&h, "req-fu5").await;
    let found = aos_kernel::request_workdir(h.log.as_ref(), &RequestId::new("req-fu5").unwrap())
        .await
        .unwrap();
    assert_eq!(found.as_deref(), Some(h.workdir.as_str()));
}

#[tokio::test]
async fn planner_receives_a_repo_map_of_the_workdir() {
    let f = fake();
    f.push(text(&plan(vec![node("a", &[], 1, "true")]), 10));
    f.push(text("done a", 10));
    let h = harness(f.clone(), ledger(5_000_000)).await;
    let root = std::path::Path::new(&h.workdir);
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("src/lib.rs"), "pub fn answer() {}\n").unwrap();
    let (out, _) = solve(&h, "req-map").await;
    assert_eq!(out.status, SolveStatus::Verified);
    let first = &f.requests()[0];
    let Part::Text { text } = &first.messages[0].parts[0] else {
        panic!("expected text");
    };
    assert!(
        text.contains("Repository files:\nsrc/lib.rs (1 lines): fn answer"),
        "{text}"
    );
}

struct FakeAssembler {
    fail: bool,
    budgets: Mutex<Vec<(String, u64)>>,
}

impl FakeAssembler {
    fn new(fail: bool) -> Arc<Self> {
        Arc::new(Self {
            fail,
            budgets: Mutex::new(Vec::new()),
        })
    }
}

impl ContextAssembler for FakeAssembler {
    fn assemble<'a>(
        &'a self,
        query: ContextQuery<'a>,
        budget_tokens: u64,
    ) -> BoxFuture<'a, aos_context::Result<ContextPack>> {
        self.budgets
            .lock()
            .unwrap()
            .push((query.model.to_owned(), budget_tokens));
        let fail = self.fail;
        Box::pin(async move {
            if fail {
                return Err(aos_context::Error::Count("count_tokens refused".into()));
            }
            Ok(ContextPack {
                items: vec![ContextItem {
                    source: "src/lib.rs:1-1".into(),
                    text: "1\tfn hello_context() {}".into(),
                    tokens: 7,
                }],
                tokens: 7,
            })
        })
    }
}

async fn harness_ctx(f: Arc<FakeProvider>, ctx: Option<Arc<dyn ContextAssembler>>) -> Harness {
    build_routed(f, ledger(5_000_000), None, None, false, None, ctx).await
}

fn context_events(events: &[aos_core::Event]) -> Vec<EventKind> {
    events
        .iter()
        .filter(|e| matches!(e.kind, EventKind::ContextAssembled { .. }))
        .map(|e| e.kind.clone())
        .collect()
}

#[tokio::test]
async fn context_assembled_is_logged_per_attempt_with_the_tier_budget() {
    let f = fake();
    f.push(text(
        &plan(vec![node(
            "a",
            &[],
            2,
            "test -f marker || { touch marker; exit 1; }",
        )]),
        0,
    ));
    f.push(text("first try", 0));
    f.push(text("second try", 0));
    let asm = FakeAssembler::new(false);
    let h = harness_ctx(f.clone(), Some(asm.clone())).await;
    let (out, _) = solve(&h, "req-ctx1").await;
    assert!(out.verified, "{out:?}");
    assert_eq!(
        *asm.budgets.lock().unwrap(),
        [
            ("claude-haiku-5-5".to_owned(), 8_000),
            ("claude-sonnet-5-5".to_owned(), 16_000)
        ]
    );
    let events = request_events(&h, "req-ctx1").await;
    let ctx = context_events(&events);
    assert_eq!(ctx.len(), 2);
    assert_eq!(
        ctx[1],
        EventKind::ContextAssembled {
            items: vec![aos_core::ContextItemRef {
                source: "src/lib.rs:1-1".into(),
                tokens: 7,
            }],
            tokens: 7,
            budget: 16_000,
            error: None,
        }
    );
    let kinds: Vec<&str> = events
        .iter()
        .filter_map(|e| match e.kind {
            EventKind::NodeRouted { .. } => Some("routed"),
            EventKind::ContextAssembled { .. } => Some("context"),
            EventKind::AttemptRecorded { .. } => Some("recorded"),
            _ => None,
        })
        .collect();
    assert_eq!(
        kinds,
        [
            "routed", "context", "recorded", "routed", "context", "recorded"
        ]
    );
    assert!(
        events
            .iter()
            .all(|e| { !matches!(e.kind, EventKind::ContextAssembled { .. }) || e.node.is_some() })
    );
}

#[tokio::test]
async fn task_text_carries_the_context_section_before_the_node_text() {
    let f = fake();
    f.push(text(&plan(vec![node("a", &[], 1, "true")]), 0));
    f.push(text("ok", 0));
    let h = harness_ctx(f.clone(), Some(FakeAssembler::new(false))).await;
    let (out, _) = solve(&h, "req-ctx2").await;
    assert!(out.verified, "{out:?}");
    let t = first_task_text(&f);
    let request = t.find("build the thing").unwrap();
    let section = t.find(aos_context::CONTEXT_HEADER).unwrap();
    let item = t
        .find("=== src/lib.rs:1-1\n1\tfn hello_context() {}")
        .unwrap();
    let node_text = t.find("Node a: node a").unwrap();
    assert!(
        request < section && section < item && item < node_text,
        "{t}"
    );
}

#[tokio::test]
async fn assembler_error_is_logged_and_the_attempt_still_runs() {
    let f = fake();
    f.push(text(&plan(vec![node("a", &[], 1, "true")]), 0));
    f.push(text("ok", 0));
    let h = harness_ctx(f.clone(), Some(FakeAssembler::new(true))).await;
    let (out, _) = solve(&h, "req-ctx3").await;
    assert!(out.verified, "{out:?}");
    let ctx = context_events(&request_events(&h, "req-ctx3").await);
    assert_eq!(
        ctx,
        [EventKind::ContextAssembled {
            items: vec![],
            tokens: 0,
            budget: 8_000,
            error: Some("token count failed: count_tokens refused".into()),
        }]
    );
    assert!(!first_task_text(&f).contains(aos_context::CONTEXT_HEADER));
}

#[tokio::test]
async fn no_assembler_logs_no_context_event() {
    let f = fake();
    f.push(text(&plan(vec![node("a", &[], 1, "true")]), 0));
    f.push(text("ok", 0));
    let h = harness_ctx(f.clone(), None).await;
    let (out, _) = solve(&h, "req-ctx4").await;
    assert!(out.verified, "{out:?}");
    assert!(context_events(&request_events(&h, "req-ctx4").await).is_empty());
    assert!(!first_task_text(&f).contains(aos_context::CONTEXT_HEADER));
}

#[test]
fn context_budgets_default_by_tier_and_fit_the_input_assumption() {
    let opts = SolveOpts::new(RequestId::new("r").unwrap());
    let b = opts.context_budgets;
    assert_eq!(
        [Tier::Haiku, Tier::Sonnet, Tier::Opus, Tier::Fable].map(|t| b.for_tier(t)),
        [8_000, 16_000, 24_000, 32_000]
    );
    assert_eq!(
        [Tier::Haiku, Tier::Sonnet, Tier::Opus, Tier::Fable].map(|t| attempt_input(&opts, t)),
        [20_000, 24_000, 32_000, 40_000]
    );
    let mut off = opts.clone();
    off.context_budgets = no_context_budget();
    assert_eq!(attempt_input(&off, Tier::Opus), 20_000);
}

fn no_context_budget() -> ContextBudgets {
    ContextBudgets {
        haiku: 0,
        sonnet: 0,
        opus: 0,
        fable: 0,
    }
}

struct FakeLibrarian {
    calls: Mutex<Vec<(aos_librarian::LessonInput, MicroUsd)>>,
}

impl aos_librarian::Librarian for FakeLibrarian {
    fn record(
        &self,
        input: aos_librarian::LessonInput,
        remaining: MicroUsd,
    ) -> BoxFuture<'_, aos_librarian::Result<aos_librarian::LessonReport>> {
        self.calls.lock().unwrap().push((input, remaining));
        Box::pin(async {
            Ok(aos_librarian::LessonReport {
                written: vec!["x".into()],
                cost: MicroUsd(9),
                ..Default::default()
            })
        })
    }
}

fn fake_librarian() -> Arc<FakeLibrarian> {
    Arc::new(FakeLibrarian {
        calls: Mutex::new(Vec::new()),
    })
}

fn with_librarian(h: Harness, l: Arc<dyn aos_librarian::Librarian>) -> Harness {
    Harness {
        kernel: h.kernel.with_librarian(l),
        ..h
    }
}

fn lesson_events(events: &[aos_core::Event]) -> Vec<EventKind> {
    events
        .iter()
        .filter(|e| matches!(e.kind, EventKind::LessonsRecorded { .. }))
        .map(|e| e.kind.clone())
        .collect()
}

const MARKER_VERIFY: &str = "test -f marker || { touch marker; exit 1; }";

#[tokio::test]
async fn no_failed_attempt_means_no_librarian_call_and_no_event() {
    let f = fake();
    f.push(text(&plan(vec![node("a", &[], 1, "true")]), 0));
    f.push(text("ok", 0));
    let lib = fake_librarian();
    let h = with_librarian(harness(f, ledger(5_000_000)).await, lib.clone());
    let (out, _) = solve(&h, "req-lib0").await;
    assert!(out.verified, "{out:?}");
    assert!(lib.calls.lock().unwrap().is_empty());
    assert!(lesson_events(&request_events(&h, "req-lib0").await).is_empty());
}

#[tokio::test]
async fn librarian_gets_this_rounds_attempts_and_its_cost_counts() {
    let f = fake();
    f.push(text(&plan(vec![node("a", &[], 2, MARKER_VERIFY)]), 10));
    f.push(text("first try", 1));
    f.push(text("second try", 2));
    let lib = fake_librarian();
    let h = with_librarian(harness(f, ledger(5_000_000)).await, lib.clone());
    let (out, _) = solve(&h, "req-lib1").await;
    assert!(out.verified, "{out:?}");
    assert_eq!(out.cost, MicroUsd(22));
    let calls = lib.calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 1);
    let (input, remaining) = &calls[0];
    assert_eq!(*remaining, MicroUsd(5_000_000));
    assert_eq!(input.request, "req-lib1");
    assert_eq!(input.nodes.len(), 1);
    assert_eq!(input.nodes[0].kind, "other");
    let a = &input.nodes[0].attempts;
    assert_eq!(a.len(), 2);
    assert_eq!(a[0].tier, Some(Tier::Haiku));
    assert!(!a[0].passed && a[1].passed);
    assert!(a[0].reason.contains("marker"), "{}", a[0].reason);
    let events = request_events(&h, "req-lib1").await;
    let n = events.len();
    assert!(matches!(
        events[n - 2].kind,
        EventKind::LessonsRecorded { .. }
    ));
    assert!(matches!(events[n - 1].kind, EventKind::RunEnded { .. }));
    assert_eq!(
        aos_kernel::outcome_from_events(&RequestId::new("req-lib1").unwrap(), &events),
        out
    );
}

#[tokio::test]
async fn budget_stop_skips_the_librarian() {
    let f = fake();
    f.push(text(&plan(vec![node("a", &[], 1, "false")]), 500));
    f.push(text("tried", 600));
    let l = ledger(1500);
    let metered = Arc::new(Metered {
        inner: f.clone(),
        ledger: l.clone(),
        worst: MicroUsd(1000),
    });
    let lib = fake_librarian();
    let h = with_librarian(harness(metered, l).await, lib.clone());
    let (out, _) = solve_cheap(&h, "req-lib2").await;
    assert_eq!(out.status, SolveStatus::BudgetExceeded, "{out:?}");
    assert!(lib.calls.lock().unwrap().is_empty());
    assert!(lesson_events(&request_events(&h, "req-lib2").await).is_empty());
}

#[tokio::test]
async fn follow_up_round_without_failures_does_not_call_the_librarian() {
    let f = fake();
    let lib = fake_librarian();
    let h = with_librarian(harness(f.clone(), ledger(5_000_000)).await, lib.clone());
    failed_request(&f, &h, "req-lib3").await;
    let earlier = lib.calls.lock().unwrap().len();
    assert_eq!(earlier, 1);
    f.push(text(&plan(vec![node("c", &[], 1, "true")]), 0));
    f.push(text("ok", 1));
    let out = follow_up(&h, "req-lib3", "another way").await.unwrap();
    assert!(out.verified, "{out:?}");
    assert_eq!(lib.calls.lock().unwrap().len(), 1);
    let events = request_events(&h, "req-lib3").await;
    assert_eq!(
        aos_kernel::outcome_from_events(&RequestId::new("req-lib3").unwrap(), &events),
        out
    );
}

struct WordCounter;

impl aos_context::TokenCounter for WordCounter {
    fn count<'a>(
        &'a self,
        _model: &'a str,
        text: &'a str,
    ) -> BoxFuture<'a, aos_context::Result<u64>> {
        let n = text.split_whitespace().count() as u64;
        Box::pin(async move { Ok(n) })
    }
}

fn lesson_answer(cost: u64) -> aos_model::Result<ChatResponse> {
    text(
        &json!({"lessons": [{
            "title": "Node verify needs the marker file",
            "symptom": "the verify command of node a exits 1 on the first attempt",
            "cause": "the check only passes once a marker file exists in the workdir",
            "fix": "create the marker file before running the node verify command",
            "tags": ["verify"],
            "update_of": null
        }]})
        .to_string(),
        cost,
    )
}

async fn learning_harness(
    f: &Arc<FakeProvider>,
    kb_dir: &std::path::Path,
) -> (Harness, Arc<aos_kb::DirKb>) {
    let kb = Arc::new(
        aos_kb::DirKb::open(vec![aos_kb::KbRoot {
            path: kb_dir.to_path_buf(),
            writable: true,
        }])
        .unwrap(),
    );
    let asm: Arc<dyn ContextAssembler> = Arc::new(aos_context::PackAssembler::new(
        kb.clone(),
        Arc::new(WordCounter),
    ));
    let h = harness_ctx(f.clone(), Some(asm)).await;
    let lib = aos_librarian::LlmLibrarian::new(f.clone(), kb.clone())
        .unwrap()
        .with_today("2026-12-13");
    (with_librarian(h, Arc::new(lib)), kb)
}

#[tokio::test]
async fn a_lesson_from_a_failed_attempt_reaches_the_next_context_pack() {
    let f = fake();
    let kb_dir = tempfile::tempdir().unwrap();
    let (h, kb) = learning_harness(&f, kb_dir.path()).await;
    f.push(text(&plan(vec![node("a", &[], 2, MARKER_VERIFY)]), 10));
    f.push(text("first try", 1));
    f.push(text("second try", 2));
    f.push(lesson_answer(40));
    let (out, _) = solve(&h, "req-learn1").await;
    assert!(out.verified, "{out:?}");
    assert_eq!(out.cost, MicroUsd(53));
    let reqs = f.requests();
    assert_eq!(reqs.len(), 4);
    assert_eq!(reqs[3].model.model, "claude-haiku-5-5");
    assert!(reqs[3].output_schema.is_some());
    let Part::Text { text: prompt } = &reqs[3].messages[0].parts[0] else {
        panic!("expected text");
    };
    assert!(prompt.contains("- node a (other): node a"), "{prompt}");
    assert!(
        prompt.contains("attempt 1: tier haiku, effort high, FAILED"),
        "{prompt}"
    );
    assert!(
        prompt.contains("attempt 2: tier sonnet, effort low, passed"),
        "{prompt}"
    );
    assert!(prompt.contains("marker"), "{prompt}");
    let id = "node-verify-needs-the-marker-file";
    let events = request_events(&h, "req-learn1").await;
    assert_eq!(
        lesson_events(&events),
        [EventKind::LessonsRecorded {
            written: vec![id.into()],
            updated: vec![],
            dropped: 0,
            cost: MicroUsd(40),
            error: None,
        }]
    );
    assert_eq!(
        aos_kernel::outcome_from_events(&RequestId::new("req-learn1").unwrap(), &events),
        out
    );
    assert!(kb_dir.path().join(format!("gotchas/{id}.md")).is_file());
    assert_eq!(kb.search_hits("marker file", 1).unwrap()[0].id, id);

    std::fs::remove_file(std::path::Path::new(&h.workdir).join("marker")).unwrap();
    f.push(text(&plan(vec![node("b", &[], 1, "true")]), 0));
    f.push(text("ok", 0));
    let (next, _) = solve(&h, "req-learn2").await;
    assert!(next.verified, "{next:?}");
    let ctx = context_events(&request_events(&h, "req-learn2").await);
    let EventKind::ContextAssembled { items, .. } = &ctx[0] else {
        panic!("expected context");
    };
    assert!(
        items.iter().any(|i| i.source == format!("kb:{id}")),
        "{items:?}"
    );
    let Part::Text { text: task } = &f.requests()[5].messages[0].parts[0] else {
        panic!("expected text");
    };
    assert!(
        task.contains("create the marker file before running"),
        "{task}"
    );
}

#[tokio::test]
async fn malformed_librarian_output_is_logged_and_the_outcome_stands() {
    let f = fake();
    let kb_dir = tempfile::tempdir().unwrap();
    let (h, kb) = learning_harness(&f, kb_dir.path()).await;
    f.push(text(&plan(vec![node("a", &[], 2, MARKER_VERIFY)]), 0));
    f.push(text("first try", 0));
    f.push(text("second try", 0));
    f.push(text("here are my lessons: none", 7));
    let (out, _) = solve(&h, "req-learn3").await;
    assert_eq!(out.status, SolveStatus::Verified, "{out:?}");
    assert!(out.verified);
    assert_eq!(out.cost, MicroUsd(7));
    let events = request_events(&h, "req-learn3").await;
    let lessons = lesson_events(&events);
    let EventKind::LessonsRecorded {
        error,
        written,
        cost,
        ..
    } = &lessons[0]
    else {
        panic!("expected lessons");
    };
    assert!(
        error.as_deref().unwrap().contains("not valid lessons JSON"),
        "{error:?}"
    );
    assert!(written.is_empty());
    assert_eq!(*cost, MicroUsd(7));
    assert!(kb.list_entries().is_empty());
    assert_eq!(
        aos_kernel::outcome_from_events(&RequestId::new("req-learn3").unwrap(), &events),
        out
    );
}

#[tokio::test]
async fn librarian_is_skipped_when_its_worst_case_call_does_not_fit() {
    let f = fake();
    let kb_dir = tempfile::tempdir().unwrap();
    let kb = Arc::new(
        aos_kb::DirKb::open(vec![aos_kb::KbRoot {
            path: kb_dir.path().to_path_buf(),
            writable: true,
        }])
        .unwrap(),
    );
    let lib = aos_librarian::LlmLibrarian::new(f.clone(), kb).unwrap();
    let h = with_librarian(harness(f.clone(), ledger(30_000)).await, Arc::new(lib));
    f.push(text(&plan(vec![node("a", &[], 2, MARKER_VERIFY)]), 0));
    f.push(text("first try", 0));
    f.push(text("second try", 0));
    let (out, _) = solve_cheap(&h, "req-learn4").await;
    assert!(out.verified, "{out:?}");
    assert_eq!(f.requests().len(), 3);
    let lessons = lesson_events(&request_events(&h, "req-learn4").await);
    let EventKind::LessonsRecorded { error, cost, .. } = &lessons[0] else {
        panic!("expected lessons");
    };
    assert!(
        error.as_deref().unwrap().starts_with("skipped:"),
        "{error:?}"
    );
    assert_eq!(*cost, MicroUsd(0));
}

#[tokio::test]
async fn a_write_outside_the_node_scope_is_denied_in_its_attempt() {
    let f = fake();
    let mut a = node("a", &[], 1, "test ! -e src/b.rs");
    a["write"] = json!(["src/a.rs"]);
    f.push(text(&plan(vec![a]), 0));
    f.push(Ok(ChatResponse {
        model: ModelRef::new(pid(), "claude-haiku-5-5").unwrap(),
        parts: vec![Part::ToolCall {
            id: "w1".into(),
            name: "write_file".into(),
            input: json!({"path": "src/b.rs", "content": "x"}),
        }],
        stop: StopReason::ToolUse,
        usage: Usage::default(),
        cost: Cost::Priced(MicroUsd(0)),
    }));
    f.push(text("ok", 0));
    let h = build_full(
        f.clone(),
        ledger(5_000_000),
        None,
        None,
        false,
        None,
        None,
        true,
    )
    .await;
    let seen: Mutex<Vec<aos_core::Event>> = Mutex::new(Vec::new());
    let observer = |p: Progress<'_>| {
        if let Progress::Event(e) = p {
            seen.lock().unwrap().push(e.clone());
        }
    };
    let out = h
        .kernel
        .solve(
            "build the thing",
            &h.workdir,
            SolveOpts::new(RequestId::new("req-cap1").unwrap()),
            &observer,
        )
        .await
        .unwrap();
    assert!(out.verified, "{out:?}");
    let events = seen.into_inner().unwrap();
    let denied: Vec<_> = events
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::CapabilityDenied {
                call_id,
                tool,
                reason,
            } => Some((
                e.session.to_string(),
                call_id.clone(),
                tool.clone(),
                reason.clone(),
            )),
            _ => None,
        })
        .collect();
    assert_eq!(
        denied,
        [(
            out.nodes[0].attempts[0].session.to_string(),
            "w1".to_owned(),
            "write_file".to_owned(),
            "outside this node's write scope: src/b.rs; allowed: src/a.rs".to_owned(),
        )]
    );
    assert!(!std::path::Path::new(&h.workdir).join("src/b.rs").exists());
    let t = first_task_text(&f);
    assert!(
        t.contains("Write only paths matching these repository-relative globs; writes elsewhere are refused or need the user's approval:\n- src/a.rs\n"),
        "{t}"
    );
}

struct SandboxedShell;

impl Tool for SandboxedShell {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "bash".into(),
            description: "writes files".into(),
            input_schema: json!({"type": "object", "additionalProperties": false, "properties": {}}),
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
            for w in input["writes"].as_array().unwrap() {
                let path = ctx.root.join(w["path"].as_str().unwrap());
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, w["content"].as_str().unwrap()).unwrap();
            }
            Ok(ToolOutput {
                content: "ok".into(),
                is_error: false,
                shell: None,
            })
        })
    }
}

fn git(dir: &str, args: &[&str]) {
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
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn put(h: &Harness, rel: &str, content: &str) {
    let path = std::path::Path::new(&h.workdir).join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

fn read(h: &Harness, rel: &str) -> Option<String> {
    std::fs::read_to_string(std::path::Path::new(&h.workdir).join(rel)).ok()
}

async fn scoped_repo(writes: serde_json::Value, retries: usize) -> (Harness, Arc<FakeProvider>) {
    let f = fake();
    let mut a = node("a", &[], 1, "true");
    a["write"] = json!(["src/a.rs"]);
    f.push(text(&plan(vec![a]), 0));
    f.push(Ok(ChatResponse {
        model: ModelRef::new(pid(), "claude-haiku-5-5").unwrap(),
        parts: vec![Part::ToolCall {
            id: "b1".into(),
            name: "bash".into(),
            input: json!({ "writes": writes }),
        }],
        stop: StopReason::ToolUse,
        usage: Usage::default(),
        cost: Cost::Priced(MicroUsd(0)),
    }));
    for _ in 0..=retries {
        f.push(text("ok", 0));
    }
    let h = build_full(
        f.clone(),
        ledger(5_000_000),
        None,
        None,
        false,
        None,
        None,
        true,
    )
    .await;
    git(&h.workdir, &["init", "-q"]);
    put(&h, "src/a.rs", "a\n");
    put(&h, "src/c.rs", "c\n");
    put(&h, "src/d.rs", "d\n");
    git(&h.workdir, &["add", "."]);
    git(&h.workdir, &["commit", "-q", "-m", "init"]);
    (h, f)
}

async fn solve_events(h: &Harness, request: &str) -> (SolveOutcome, Vec<aos_core::Event>) {
    let seen: Mutex<Vec<aos_core::Event>> = Mutex::new(Vec::new());
    let observer = |p: Progress<'_>| {
        if let Progress::Event(e) = p {
            seen.lock().unwrap().push(e.clone());
        }
    };
    let out = h
        .kernel
        .solve(
            "build the thing",
            &h.workdir,
            SolveOpts::new(RequestId::new(request).unwrap()),
            &observer,
        )
        .await
        .unwrap();
    (out, seen.into_inner().unwrap())
}

fn scope_denials(events: &[aos_core::Event], request: &str) -> Vec<String> {
    events
        .iter()
        .filter(|e| e.session.as_str() == request)
        .filter_map(|e| match &e.kind {
            EventKind::CapabilityDenied {
                call_id,
                tool,
                reason,
            } if call_id == "attempt" && tool == "scope_check" => Some(reason.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn sandboxed_writes_outside_the_scope_are_reverted_and_fail_the_attempt() {
    let (h, _f) = scoped_repo(
        json!([
            {"path": "src/a.rs", "content": "agent a\n"},
            {"path": "src/c.rs", "content": "agent c\n"},
            {"path": "src/d.rs", "content": "agent d\n"},
            {"path": "new/deep/file.txt", "content": "new\n"}
        ]),
        1,
    )
    .await;
    put(&h, "src/d.rs", "dirty d\n");
    let (out, events) = solve_events(&h, "req-scope1").await;
    let expected = "the attempt wrote outside this node's write scope: new/deep/file.txt, src/c.rs, src/d.rs; allowed: src/a.rs; those changes were reverted";
    let first = &out.nodes[0].attempts[0];
    assert!(!first.passed);
    assert_eq!(first.reason, expected);
    assert_eq!(scope_denials(&events, "req-scope1"), [expected]);
    assert!(out.verified, "{out:?}");
    assert_eq!(out.nodes[0].attempts.len(), 2);
    assert_eq!(read(&h, "src/a.rs").as_deref(), Some("agent a\n"));
    assert_eq!(read(&h, "src/c.rs").as_deref(), Some("c\n"));
    assert_eq!(read(&h, "src/d.rs").as_deref(), Some("dirty d\n"));
    assert_eq!(read(&h, "new/deep/file.txt"), None);
    assert!(!std::path::Path::new(&h.workdir).join("new").exists());
}

#[tokio::test]
async fn sandboxed_writes_inside_the_scope_pass() {
    let (h, _f) = scoped_repo(json!([{"path": "src/a.rs", "content": "agent a\n"}]), 0).await;
    let (out, events) = solve_events(&h, "req-scope2").await;
    assert!(out.verified, "{out:?}");
    assert_eq!(out.nodes[0].attempts.len(), 1);
    assert!(scope_denials(&events, "req-scope2").is_empty());
    assert_eq!(read(&h, "src/a.rs").as_deref(), Some("agent a\n"));
}

#[tokio::test]
async fn dirty_files_outside_the_scope_that_the_attempt_left_alone_stay() {
    let (h, _f) = scoped_repo(json!([{"path": "src/a.rs", "content": "agent a\n"}]), 0).await;
    put(&h, "src/c.rs", "my local edit\n");
    put(&h, "notes.txt", "untracked notes\n");
    let (out, events) = solve_events(&h, "req-scope3").await;
    assert!(out.verified, "{out:?}");
    assert!(scope_denials(&events, "req-scope3").is_empty());
    assert_eq!(read(&h, "src/c.rs").as_deref(), Some("my local edit\n"));
    assert_eq!(read(&h, "notes.txt").as_deref(), Some("untracked notes\n"));
}
