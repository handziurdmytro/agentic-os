#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};

use aos_context::{ContextAssembler, ContextPack, ContextQuery};
use aos_core::{BoxFuture, Effort, MicroUsd, ModelChoice, ModelRef, ProviderId, RequestId, Tier};
use aos_harness::AgentLoop;
use aos_harness::approval::DenyAll;
use aos_kernel::{
    BacklogFilter, KernelDeps, LocalKernel, Progress, SolveOpts, SolveOutcome, SolveStatus,
    TaskCard, backlog_graph, card_graph, select_backlog,
};
use aos_model::decide::FakeDecider;
use aos_model::fake::FakeProvider;
use aos_model::{
    ChatResponse, Cost, Decision, DecisionValue, ModelCapabilities, ModelProvider, Part,
    SpendLedger, SpendLimit, StopReason, Usage,
};
use aos_planner::FixedPlanner;
use aos_router::{FloorRouter, PolicyRouter, Router};
use aos_sandbox::{Confinement, LocalSandbox, Sandbox, SandboxSpec};
use aos_store::MemoryEventLog;
use aos_tools::{ToolContext, ToolSet};
use aos_verify::CommandVerifier;
use serde_json::json;

fn pid() -> ProviderId {
    ProviderId::new("anthropic").unwrap()
}

fn caps() -> ModelCapabilities {
    ModelCapabilities {
        context_window: 200_000,
        max_output: 64_000,
        tool_use: true,
        effort: true,
        prompt_cache: true,
        advisor: false,
        structured_output: true,
        exact_token_count: false,
    }
}

fn fake() -> Arc<FakeProvider> {
    let mut f = FakeProvider::new(pid(), 0);
    for m in [
        "claude-haiku-5-5",
        "claude-sonnet-5-5",
        "claude-opus-5-5",
        "claude-fable-5-2",
    ] {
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

fn card(complexity: u8, verify: &str, budget: u64) -> TaskCard {
    serde_json::from_value(json!({
        "id": "T-0900", "title": "Card under test", "status": "todo", "milestone": "M8",
        "kind": "docs", "goal": "Write the file.", "why": "Because the card says so.",
        "acceptance": ["the file exists"], "scope": {"read": [], "write": ["docs/**"]},
        "deps": [], "complexity": complexity, "risk": "low", "tier": "sonnet",
        "effort": "medium", "advisor": false, "context_budget_tokens": budget,
        "kb_refs": [], "verify": [verify], "attempts": []
    }))
    .unwrap()
}

struct BudgetProbe {
    budgets: Mutex<Vec<u64>>,
}

impl ContextAssembler for BudgetProbe {
    fn assemble<'a>(
        &'a self,
        _query: ContextQuery<'a>,
        budget_tokens: u64,
    ) -> BoxFuture<'a, aos_context::Result<ContextPack>> {
        self.budgets.lock().unwrap().push(budget_tokens);
        Box::pin(async {
            Ok(ContextPack {
                items: vec![],
                tokens: 0,
            })
        })
    }
}

struct Setup {
    _dir: tempfile::TempDir,
    workdir: String,
    kernel: LocalKernel,
}

async fn setup(
    f: Arc<FakeProvider>,
    card: &TaskCard,
    floor: bool,
    decider: Option<Arc<dyn aos_model::Decider>>,
    context: Option<Arc<dyn ContextAssembler>>,
) -> Setup {
    let graph = card_graph(card, RequestId::new("placeholder").unwrap()).unwrap();
    let floors = if floor {
        vec![(graph.nodes[0].id.clone(), aos_kernel::card_floor(card))]
    } else {
        vec![]
    };
    setup_graph(f, graph, &floors, floor, decider, context).await
}

async fn setup_graph(
    f: Arc<FakeProvider>,
    graph: aos_core::TaskGraph,
    floors: &[(aos_core::NodeId, ModelChoice)],
    single_floor: bool,
    decider: Option<Arc<dyn aos_model::Decider>>,
    context: Option<Arc<dyn ContextAssembler>>,
) -> Setup {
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
    let agent_log: Arc<dyn aos_store::EventLog> = log.clone();
    let provider: Arc<dyn ModelProvider> = f.clone();
    let agents: aos_kernel::AgentFactory = Arc::new(move |env: &aos_kernel::AttemptEnv<'_>| {
        Ok(AgentLoop::new(
            provider.clone(),
            agent_log.clone(),
            ToolSet::new(vec![]).map_err(|e| e.to_string())?,
            Arc::new(DenyAll),
            ToolContext {
                sandbox: env.sandbox.clone(),
                root: env.root.to_path_buf(),
                caps: None,
            },
        ))
    });
    let caps = f.clone();
    let policy = PolicyRouter::new(move |m| caps.capabilities(m).is_some(), |_, _| false);
    let usable = policy.usable();
    let router: Arc<dyn Router> = match (floors, single_floor) {
        ([(_, hint)], true) => Arc::new(FloorRouter::new(Arc::new(policy), &usable, hint)),
        ([], _) => Arc::new(policy),
        (many, _) => Arc::new(FloorRouter::per_node(Arc::new(policy), &usable, many)),
    };
    let deps = KernelDeps {
        planner: Arc::new(FixedPlanner::new(graph)),
        router,
        verifier: Arc::new(CommandVerifier::new(sandbox)),
        sandbox: id,
        log,
        ledger: Arc::new(SpendLedger::new(SpendLimit {
            cap: MicroUsd(5_000_000),
            max_requests_per_minute: 1000,
        })),
        provider: pid(),
        pricing: Some(f.clone()),
        agents,
        context,
    };
    let kernel = match decider {
        Some(d) => LocalKernel::new(deps).with_decider(d),
        None => LocalKernel::new(deps),
    };
    Setup {
        _dir: dir,
        workdir,
        kernel,
    }
}

async fn run(s: &Setup, replan: bool) -> SolveOutcome {
    let mut opts = SolveOpts::new(RequestId::new("req-card").unwrap());
    opts.replan = replan;
    s.kernel
        .solve("Task card T-0900", &s.workdir, opts, &|_| {})
        .await
        .unwrap()
}

#[tokio::test]
async fn a_fixed_card_plan_runs_without_a_planner_call() {
    let f = fake();
    f.push(text("done", 10));
    let c = card(1, "true", 30_000);
    let s = setup(f.clone(), &c, false, None, None).await;
    let out = run(&s, false).await;
    assert!(out.verified, "{out:?}");
    assert_eq!(out.cost, MicroUsd(10));
    assert_eq!(out.nodes.len(), 1);
    assert_eq!(out.nodes[0].id.as_str(), "T-0900");
    assert_eq!(out.nodes[0].attempts[0].model, "claude-haiku-5-5");
    let requests = f.requests();
    assert_eq!(requests.len(), 1, "only the agent call");
    assert_eq!(requests[0].model.model, "claude-haiku-5-5");
}

#[tokio::test]
async fn replan_off_fails_after_the_ladder_without_asking_next_step() {
    let f = fake();
    for _ in 0..3 {
        f.push(text("tried", 0));
    }
    let asked = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = asked.clone();
    let decider = Arc::new(FakeDecider::new("fake", move |q| {
        seen.lock().unwrap().push(q.name.clone());
        Ok(Decision {
            question: q.name.clone(),
            value: DecisionValue::Choice("replan".into()),
            probability: 0.99,
            probabilities: Default::default(),
            backend: "fake".into(),
            cost: MicroUsd(0),
        })
    }));
    let c = card(4, "false", 30_000);
    let s = setup(f.clone(), &c, false, Some(decider), None).await;
    let out = run(&s, false).await;
    assert_eq!(out.status, SolveStatus::Failed, "{out:?}");
    assert_eq!(out.nodes.len(), 1);
    assert_eq!(out.nodes[0].attempts.len(), 3);
    assert!(
        out.detail
            .unwrap_or_default()
            .contains("re-planning is off"),
    );
    assert!(asked.lock().unwrap().iter().all(|q| q != "next_step"));
}

#[tokio::test]
async fn the_node_context_budget_caps_the_tier_budget() {
    let f = fake();
    f.push(text("done", 0));
    let probe = Arc::new(BudgetProbe {
        budgets: Mutex::new(Vec::new()),
    });
    let c = card(1, "true", 5_000);
    let s = setup(f, &c, false, None, Some(probe.clone())).await;
    assert!(run(&s, false).await.verified);
    assert_eq!(*probe.budgets.lock().unwrap(), [5_000]);
}

#[tokio::test]
async fn the_card_tier_floor_lifts_the_first_rung() {
    let f = fake();
    f.push(text("done", 0));
    let c = card(1, "true", 30_000);
    let s = setup(f.clone(), &c, true, None, None).await;
    let out = run(&s, false).await;
    assert!(out.verified, "{out:?}");
    assert_eq!(out.nodes[0].attempts[0].model, "claude-sonnet-5-5");
    assert_eq!(
        aos_kernel::card_floor(&c),
        ModelChoice {
            tier: Tier::Sonnet,
            effort: Effort::Medium,
            advisor: None
        }
    );
}

fn backlog_card(id: &str, deps: &[&str], verify: &str, tier: &str) -> TaskCard {
    serde_json::from_value(json!({
        "id": id, "title": format!("Card {id}"), "status": "todo", "milestone": "M8",
        "kind": "docs", "goal": "Write the file.", "why": "Backlog test.",
        "acceptance": ["the verify command passes"],
        "scope": {"read": [], "write": [format!("{id}.txt")]},
        "deps": deps, "complexity": 1, "risk": "low", "tier": tier,
        "effort": "low", "advisor": false, "context_budget_tokens": 30000,
        "kb_refs": [], "verify": [verify], "attempts": []
    }))
    .unwrap()
}

async fn run_backlog(s: &Setup, keep_going: bool) -> (SolveOutcome, Vec<(String, bool)>) {
    let mut opts = SolveOpts::new(RequestId::new("req-backlog").unwrap());
    opts.replan = false;
    opts.keep_going = keep_going;
    let ended = Mutex::new(Vec::new());
    let out = s
        .kernel
        .solve("Backlog", &s.workdir, opts, &|p| {
            if let Progress::NodeEnded(n) = p {
                ended
                    .lock()
                    .unwrap()
                    .push((n.id.as_str().to_owned(), n.passed));
            }
        })
        .await
        .unwrap();
    (out, ended.into_inner().unwrap())
}

fn backlog_of(cards: Vec<TaskCard>) -> aos_core::TaskGraph {
    let b = select_backlog(&cards, &BacklogFilter::default()).unwrap();
    backlog_graph(&b, RequestId::new("placeholder").unwrap()).unwrap()
}

#[tokio::test]
async fn keep_going_runs_independent_nodes_after_a_failure_and_skips_dependants() {
    let f = fake();
    for _ in 0..4 {
        f.push(text("tried", 0));
    }
    let graph = backlog_of(vec![
        backlog_card("T-0001", &[], "false", "haiku"),
        backlog_card("T-0002", &["T-0001"], "true", "haiku"),
        backlog_card("T-0003", &[], "true", "haiku"),
    ]);
    let s = setup_graph(f.clone(), graph, &[], false, None, None).await;
    let (out, ended) = run_backlog(&s, true).await;
    assert_eq!(out.status, SolveStatus::Failed, "{out:?}");
    assert_eq!(
        ended,
        [("T-0001".to_owned(), false), ("T-0003".to_owned(), true)]
    );
    let t2 = out
        .nodes
        .iter()
        .find(|n| n.id.as_str() == "T-0002")
        .unwrap();
    assert!(t2.attempts.is_empty());
    assert!(
        out.detail
            .unwrap_or_default()
            .contains("node T-0001 failed and re-planning is off"),
    );
    assert_eq!(f.requests().len(), 4);
}

#[tokio::test]
async fn without_keep_going_the_first_failure_ends_the_request() {
    let f = fake();
    for _ in 0..4 {
        f.push(text("tried", 0));
    }
    let graph = backlog_of(vec![
        backlog_card("T-0001", &[], "false", "haiku"),
        backlog_card("T-0003", &[], "true", "haiku"),
    ]);
    let s = setup_graph(f.clone(), graph, &[], false, None, None).await;
    let (out, ended) = run_backlog(&s, false).await;
    assert_eq!(out.status, SolveStatus::Failed, "{out:?}");
    assert_eq!(ended, [("T-0001".to_owned(), false)]);
    assert_eq!(f.requests().len(), 3);
}

#[tokio::test]
async fn per_node_floors_route_each_card_from_its_own_tier() {
    let f = fake();
    f.push(text("done", 0));
    f.push(text("done", 0));
    let a = backlog_card("T-0001", &[], "true", "opus");
    let b = backlog_card("T-0002", &[], "true", "haiku");
    let floors = vec![
        (
            aos_core::NodeId::new("T-0001").unwrap(),
            aos_kernel::card_floor(&a),
        ),
        (
            aos_core::NodeId::new("T-0002").unwrap(),
            aos_kernel::card_floor(&b),
        ),
    ];
    let graph = backlog_of(vec![a, b]);
    let s = setup_graph(f.clone(), graph, &floors, false, None, None).await;
    let (out, _) = run_backlog(&s, true).await;
    assert!(out.verified, "{out:?}");
    let models: Vec<&str> = out
        .nodes
        .iter()
        .map(|n| n.attempts[0].model.as_str())
        .collect();
    assert_eq!(models, ["claude-opus-5-5", "claude-haiku-5-5"]);
}
