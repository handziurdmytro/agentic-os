use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use aos_core::{
    Capability, CapabilitySet, Effort, EventKind, MicroUsd, ModelChoice, NodeId, RequestId,
    TaskGraph, aggregate,
};
use aos_harness::agent::DEFAULT_GUARD_THRESHOLD;
use aos_harness::approval::Approver;
use aos_kernel::{
    AgentFactory, AttemptEnv, AttemptRunner, KernelDeps, LocalKernel, Progress, SolveOpts,
    SolveOutcome, SolveStatus, Worker, WorktreeDeps,
};
use aos_model::spend::SpendLedger;
use aos_model::{Decider, ModelDecider, ModelProvider};
use aos_planner::{FixedPlanner, LlmPlanner, Planner};
use aos_router::{FloorRouter, PolicyRouter, Router, StatsConfig, StatsRouter};
use aos_store::EventLog;
use aos_verify::{CommandVerifier, DEFAULT_JUDGE_THRESHOLD, Unconfined};
use serde::{Deserialize, Serialize};

use crate::app::{self, AppError, Deps, RunHooks, SandboxConfig};
use crate::render::{format_usd, render_event};

pub const JUDGE_MODEL: &str = "claude-haiku-5-5";
pub const HIGH_RISK_JUDGE_MODEL: &str = "claude-sonnet-5-5";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum JudgeChoice {
    #[value(help = "Jev decision model (needs JEV_API_KEY); high-risk nodes use the model judge")]
    Jev,
    #[value(help = "Claude Haiku at low effort; high-risk nodes use Sonnet at medium effort")]
    Model,
    #[value(help = "Verify commands only")]
    None,
}

impl JudgeChoice {
    pub fn auto(lookup: impl Fn(&str) -> Option<String>) -> Self {
        match lookup(aos_jev::API_KEY_ENV) {
            Some(k) if !k.trim().is_empty() => JudgeChoice::Jev,
            _ => JudgeChoice::Model,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum RouterChoice {
    #[value(help = "Start rung from the complexity table only")]
    Policy,
    #[default]
    #[value(
        help = "Choose by observed pass rate and cost once a bucket has 20 observations; the policy otherwise"
    )]
    Stats,
}

#[derive(Debug, Clone)]
pub struct SolveRunOpts {
    pub text: String,
    pub workdir: PathBuf,
    pub planner_model: Option<String>,
    pub request: Option<String>,
    pub judge: JudgeChoice,
    pub router: RouterChoice,
    pub follow_up: bool,
    pub context: bool,
    pub librarian: bool,
    pub granted: CapabilitySet,
    pub parallel: usize,
}

pub fn check_parallel(n: usize) -> Result<usize, AppError> {
    if (1..=aos_kernel::MAX_PARALLEL).contains(&n) {
        Ok(n)
    } else {
        Err(AppError::InvalidArgument(format!(
            "parallel must be 1..={}, got {n}",
            aos_kernel::MAX_PARALLEL
        )))
    }
}

pub fn granted(allow_mcp: &[String], allow_net: &[String]) -> Result<CapabilitySet, AppError> {
    let bad = |what: &str, v: &str| AppError::InvalidArgument(format!("{what}: {v:?}"));
    let mut caps = Vec::new();
    for v in allow_mcp {
        let (server, tool) = v
            .split_once('/')
            .filter(|(s, t)| {
                !s.trim().is_empty()
                    && !t.trim().is_empty()
                    && !t.contains('/')
                    && !v.chars().any(char::is_whitespace)
            })
            .ok_or_else(|| bad("--allow-mcp needs SERVER/TOOL", v))?;
        caps.push(Capability::Mcp {
            server: server.to_owned(),
            tool: tool.to_owned(),
        });
    }
    for v in allow_net {
        if v.is_empty() || v.contains('/') || v.chars().any(char::is_whitespace) {
            return Err(bad("--allow-net needs a host name", v));
        }
        caps.push(Capability::Network { host: v.clone() });
    }
    Ok(CapabilitySet(caps))
}

pub async fn follow_up_workdir(db: &Path, request: &str) -> Result<PathBuf, AppError> {
    let id = RequestId::new(request).map_err(|e| AppError::InvalidArgument(e.to_string()))?;
    let log = app::open_log(db).await?;
    match aos_kernel::request_workdir(log.as_ref(), &id).await? {
        Some(w) => Ok(PathBuf::from(w)),
        None => Err(AppError::InvalidArgument(format!(
            "request {request} logs no workdir: it predates the workdir field and ran no attempt"
        ))),
    }
}

fn model_judge(
    provider: &Arc<dyn ModelProvider>,
    model: &str,
    effort: Effort,
) -> Result<Arc<dyn Decider>, AppError> {
    let d = ModelDecider::new(provider.clone(), model, Some(effort))
        .map_err(|e| AppError::InvalidArgument(format!("judge: {e}")))?;
    Ok(Arc::new(d))
}

type JudgePair = (Arc<dyn Decider>, Arc<dyn Decider>);

pub(crate) fn judge(choice: JudgeChoice, deps: &Deps) -> Result<Option<JudgePair>, AppError> {
    if choice == JudgeChoice::None {
        return Ok(None);
    }
    let high = model_judge(&deps.provider, HIGH_RISK_JUDGE_MODEL, Effort::Medium)?;
    let low: Arc<dyn Decider> = match choice {
        JudgeChoice::Jev => Arc::new(
            aos_jev::JevDecider::from_env()
                .map_err(|e| AppError::InvalidArgument(format!("judge: {e}")))?
                .with_ledger(deps.ledger.clone()),
        ),
        _ => model_judge(&deps.provider, JUDGE_MODEL, Effort::Low)?,
    };
    Ok(Some((low, high)))
}

pub(crate) fn judged(
    mut verifier: CommandVerifier,
    choice: JudgeChoice,
    deps: &Deps,
) -> Result<(CommandVerifier, Option<Arc<dyn Decider>>), AppError> {
    let decider = match judge(choice, deps)? {
        Some((low, high)) => {
            verifier = verifier.with_judge(low.clone(), DEFAULT_JUDGE_THRESHOLD, high);
            if choice == JudgeChoice::Jev {
                verifier = verifier.with_second_opinion(model_judge(
                    &deps.provider,
                    JUDGE_MODEL,
                    Effort::Low,
                )?);
            }
            Some(low)
        }
        None => None,
    };
    Ok((verifier, decider))
}

pub struct Remote {
    pub runner: Arc<dyn AttemptRunner>,
    pub workers: Vec<Worker>,
}

#[derive(Debug, Clone)]
pub struct FixedPlan {
    pub graph: TaskGraph,
    pub allow_replan: bool,
    pub floor: Option<ModelChoice>,
    pub node_floors: Vec<(NodeId, ModelChoice)>,
    pub keep_going: bool,
    pub shared_write: Vec<String>,
}

pub struct Prepared {
    pub kernel: LocalKernel,
    pub log: Arc<dyn aos_store::EventStore>,
    pub replan: bool,
    pub floor: Option<ModelChoice>,
    pub node_floors: BTreeMap<NodeId, Option<ModelChoice>>,
    pub keep_going: bool,
    pub shared_write: Vec<String>,
    pub granted: CapabilitySet,
    pub parallel: usize,
    pub workdir: String,
    pub request: RequestId,
    pub judge: String,
    pub notes: Vec<String>,
}

pub fn new_request_id() -> String {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("req-{ms}-{:08x}", fastrand::u32(..))
}

pub fn exit_code(outcome: &SolveOutcome) -> i32 {
    match outcome.status {
        SolveStatus::Verified if outcome.verified => 0,
        SolveStatus::BudgetExceeded => 3,
        SolveStatus::Cancelled => 130,
        _ => 1,
    }
}

pub async fn prepare(
    opts: SolveRunOpts,
    cfg: &SandboxConfig,
    deps: &Deps,
    db: &Path,
    hooks: RunHooks,
) -> Result<Prepared, AppError> {
    prepare_with(opts, cfg, deps, db, hooks, None).await
}

pub async fn prepare_with(
    opts: SolveRunOpts,
    cfg: &SandboxConfig,
    deps: &Deps,
    db: &Path,
    hooks: RunHooks,
    fixed: Option<FixedPlan>,
) -> Result<Prepared, AppError> {
    if opts.text.trim().is_empty() {
        return Err(AppError::InvalidArgument("the request is empty".to_owned()));
    }
    let parallel = check_parallel(opts.parallel)?;
    let workdir = app::canonical_workdir(&opts.workdir)?;
    app::check_db_outside(db, &workdir)?;
    if opts.follow_up && opts.request.is_none() {
        return Err(AppError::InvalidArgument(
            "a follow-up needs the request id".to_owned(),
        ));
    }
    let request = RequestId::new(opts.request.unwrap_or_else(new_request_id))
        .map_err(|e| AppError::InvalidArgument(e.to_string()))?;
    let planner = match opts.planner_model.filter(|m| !m.is_empty()) {
        Some(m) => LlmPlanner::with_model(deps.provider.clone(), &m),
        None => LlmPlanner::new(deps.provider.clone()),
    }
    .map_err(|e| AppError::InvalidArgument(e.to_string()))?;
    let mut node_hints: Vec<(NodeId, ModelChoice)> = Vec::new();
    let mut keep_going = false;
    let mut shared_write: Vec<String> = Vec::new();
    let (planner, replan, floor_hint): (Arc<dyn Planner>, bool, Option<ModelChoice>) = match fixed {
        None => (Arc::new(planner), true, None),
        Some(f) => {
            let fixed = FixedPlanner::new(f.graph);
            let fixed = if f.allow_replan {
                fixed.with_replanner(Arc::new(planner))
            } else {
                fixed
            };
            node_hints = f.node_floors;
            keep_going = f.keep_going;
            shared_write = f.shared_write;
            (Arc::new(fixed), f.allow_replan, f.floor)
        }
    };
    let log = app::open_log(db).await?;
    let (sandbox, id) = app::create_sandbox(&workdir, cfg).await?;
    let caps = deps.provider.clone();
    let advisor_caps = deps.provider.clone();
    let router = PolicyRouter::new(
        move |m| caps.capabilities(m).is_some(),
        move |executor, advisor| {
            advisor_caps
                .capabilities(executor)
                .is_some_and(|c| c.advisor)
                && aos_llm::advisor::validate_pair(
                    &aos_llm::Model::from_id(executor),
                    &aos_llm::Model::from_id(advisor),
                )
                .is_ok()
        },
    );
    let usable = router.usable();
    let router: Arc<dyn Router> = match opts.router {
        RouterChoice::Policy => Arc::new(router),
        RouterChoice::Stats => {
            let observations = log.routing_observations().await?;
            Arc::new(StatsRouter::new(
                router,
                aggregate(&observations),
                StatsConfig::new(Arc::new(fastrand::f64)),
            ))
        }
    };
    let (router, floor, node_floors): (Arc<dyn Router>, Option<ModelChoice>, _) =
        match (floor_hint, node_hints.is_empty()) {
            (Some(hint), _) => {
                let r = FloorRouter::new(router, &usable, &hint);
                let floor = r.floor();
                (Arc::new(r), floor, BTreeMap::new())
            }
            (None, false) => {
                let r = FloorRouter::per_node(router, &usable, &node_hints);
                let nodes = r.node_floors();
                (Arc::new(r), None, nodes)
            }
            (None, true) => (router, None, BTreeMap::new()),
        };
    let (mut verifier, decider) = judged(CommandVerifier::new(sandbox.clone()), opts.judge, deps)?;
    if !app::bash_is_confined(cfg.choice, cfg.network) {
        verifier = verifier.unconfined(Unconfined {
            workdir: workdir.clone(),
            allow: cfg.allow_cmds.clone(),
            approver: Some(deps.approver.clone()),
        });
    }
    let state_dir = &app::state_dir(db);
    let worktrees = WorktreeDeps {
        sandbox: sandbox.clone(),
        spec: app::sandbox_spec(&workdir, cfg),
        dir: state_dir.join("worktrees"),
    };
    let learning = if opts.context {
        crate::context::learning(
            deps.provider.clone(),
            &workdir,
            state_dir,
            opts.librarian,
            decider.clone(),
        )
    } else {
        crate::context::Learning {
            context: None,
            librarian: None,
            notes: Vec::new(),
        }
    };
    let crate::context::Learning {
        context,
        librarian,
        notes,
    } = learning;
    let agents = factory(
        deps.provider.clone(),
        deps.ledger.clone(),
        deps.approver.clone(),
        log.clone(),
        workdir.clone(),
        cfg.clone(),
        sandbox.clone(),
        hooks,
        decider.clone(),
    );
    let kernel = LocalKernel::new(KernelDeps {
        planner,
        router,
        verifier: Arc::new(verifier),
        sandbox: id,
        log: log.clone(),
        ledger: deps.ledger.clone(),
        provider: deps.provider.provider().clone(),
        pricing: Some(deps.provider.clone()),
        agents,
        context,
    })
    .with_worktrees(worktrees);
    let judge = decider
        .as_ref()
        .map_or_else(|| "none".to_owned(), |d| d.name().to_owned());
    let kernel = match decider {
        Some(d) => kernel.with_decider(d),
        None => kernel,
    };
    let kernel = match librarian {
        Some(l) => kernel.with_librarian(l),
        None => kernel,
    };
    Ok(Prepared {
        kernel,
        log,
        replan,
        floor,
        node_floors,
        keep_going,
        shared_write,
        granted: opts.granted,
        parallel,
        workdir: workdir.to_string_lossy().into_owned(),
        request,
        judge,
        notes,
    })
}

#[allow(clippy::too_many_arguments)]
fn factory(
    provider: Arc<dyn ModelProvider>,
    ledger: Arc<SpendLedger>,
    approver: Arc<dyn Approver>,
    log: Arc<dyn aos_store::EventStore>,
    workdir: PathBuf,
    cfg: SandboxConfig,
    sandbox: Arc<aos_sandbox::LocalSandbox>,
    hooks: RunHooks,
    guard: Option<Arc<dyn Decider>>,
) -> AgentFactory {
    Arc::new(move |env: &AttemptEnv<'_>| {
        let deps = Deps {
            provider: provider.clone(),
            ledger: ledger.clone(),
            approver: approver.clone(),
        };
        let log: Arc<dyn EventLog> = log.clone();
        let in_place = env.root == workdir.as_path();
        let hooks = RunHooks {
            cancel: None,
            checkpointer: hooks.checkpointer.clone().filter(|_| in_place),
        };
        app::loop_in(
            &deps,
            log,
            env.root,
            &cfg,
            sandbox.clone(),
            env.sandbox.clone(),
            hooks,
            Some(env.caps),
            env.tools,
        )
        .map(|agent| match &guard {
            Some(g) => agent.with_guard(g.clone(), DEFAULT_GUARD_THRESHOLD),
            None => agent,
        })
        .map_err(|e| e.to_string())
    })
}

fn rung_label(model: &str, effort: Option<aos_core::Effort>) -> String {
    let effort = effort
        .and_then(|e| serde_json::to_value(e).ok())
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_else(|| "default".to_owned());
    format!("{model}/{effort}")
}

pub fn summary_line(outcome: &SolveOutcome) -> String {
    let total = outcome.counted().count();
    let passed = outcome.counted().filter(|n| n.passed).count();
    let status = serde_json::to_value(outcome.status)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default();
    let mut line = format!(
        "{status}: verified {passed}/{total}, total cost {}, request {}",
        format_usd(outcome.cost),
        outcome.request
    );
    if let Some(d) = &outcome.detail {
        line.push_str(&format!("\n  {}", d.lines().next().unwrap_or_default()));
    }
    line
}

pub async fn solve_with(
    opts: SolveRunOpts,
    cfg: &SandboxConfig,
    deps: Deps,
    db: &Path,
    out: &mut (dyn Write + Send),
) -> Result<i32, AppError> {
    solve_remote(opts, cfg, deps, db, out, None).await
}

pub async fn solve_remote(
    opts: SolveRunOpts,
    cfg: &SandboxConfig,
    deps: Deps,
    db: &Path,
    out: &mut (dyn Write + Send),
    remote: Option<Remote>,
) -> Result<i32, AppError> {
    let mut prepared = prepare(opts.clone(), cfg, &deps, db, RunHooks::default()).await?;
    let mut workers = Vec::new();
    if let Some(remote) = remote {
        prepared.kernel = prepared.kernel.with_runner(remote.runner);
        for w in remote.workers {
            workers.push(tokio::spawn(async move {
                w.run(aos_harness::CancelToken::default()).await;
            }));
        }
    }
    let outcome = drive(
        &prepared,
        &opts.text,
        opts.follow_up,
        deps.ledger.limit().cap,
        db,
        out,
    )
    .await;
    for w in &workers {
        w.abort();
    }
    let outcome = outcome?;
    writeln!(out, "{}", summary_line(&outcome)).map_err(|e| AppError::Io {
        path: PathBuf::from("<output>"),
        kind: e.kind(),
    })?;
    Ok(exit_code(&outcome))
}

pub async fn drive(
    prepared: &Prepared,
    text: &str,
    follow_up: bool,
    cap: MicroUsd,
    db: &Path,
    out: &mut (dyn Write + Send),
) -> Result<SolveOutcome, AppError> {
    drive_with(prepared, text, follow_up, cap, db, out, &|_| {}).await
}

pub async fn drive_with(
    prepared: &Prepared,
    text: &str,
    follow_up: bool,
    cap: MicroUsd,
    db: &Path,
    out: &mut (dyn Write + Send),
    extra: aos_kernel::Observer<'_>,
) -> Result<SolveOutcome, AppError> {
    writeln!(
        out,
        "{}request {}, judge {}, budget {}, db {}",
        if follow_up { "follow-up of " } else { "" },
        prepared.request,
        prepared.judge,
        format_usd(cap),
        app::db_label(db)
    )
    .map_err(|e| AppError::Io {
        path: PathBuf::from("<output>"),
        kind: e.kind(),
    })?;
    for note in &prepared.notes {
        writeln!(out, "{note}").map_err(|e| AppError::Io {
            path: PathBuf::from("<output>"),
            kind: e.kind(),
        })?;
    }
    let shared = Mutex::new((&mut *out, 0usize, false, None::<usize>));
    let observer = |p: Progress<'_>| {
        extra(p);
        let Ok(mut guard) = shared.lock() else {
            return;
        };
        let o = match p {
            Progress::Outcome(o) => o,
            Progress::NodeEnded(_) => return,
            Progress::Event(ev) => {
                if matches!(
                    ev.kind,
                    EventKind::Decided { .. } | EventKind::CapabilityDenied { .. }
                ) && let Some(line) = render_event(ev, MicroUsd(0))
                {
                    let _ = writeln!(guard.0, "{line}");
                }
                return;
            }
        };
        let (w, printed, planned, base) = &mut *guard;
        let base = *base.get_or_insert_with(|| {
            if follow_up {
                *printed = o.nodes.iter().map(|n| n.attempts.len()).sum();
                o.nodes.len()
            } else {
                0
            }
        });
        if !*planned && o.nodes.len() > base {
            *planned = true;
            let ids: Vec<&str> = o.nodes[base..].iter().map(|n| n.id.as_str()).collect();
            let _ = writeln!(w, "plan: {} nodes: {}", ids.len(), ids.join(", "));
        }
        let attempts: Vec<(&str, &aos_kernel::AttemptResult)> = o
            .nodes
            .iter()
            .flat_map(|n| n.attempts.iter().map(move |a| (n.id.as_str(), a)))
            .collect();
        for (id, a) in attempts.iter().skip(*printed) {
            let verdict = if a.passed { "PASS" } else { "FAIL" };
            let _ = writeln!(
                w,
                "node {id} [{}] {verdict} cost {}",
                rung_label(&a.model, a.effort),
                format_usd(a.cost)
            );
            if !a.passed
                && let Some(first) = a.reason.lines().next()
            {
                let _ = writeln!(w, "  {first}");
            }
        }
        *printed = attempts.len();
    };
    let mut solve_opts = SolveOpts::new(prepared.request.clone());
    solve_opts.granted = prepared.granted.clone();
    solve_opts.parallel = prepared.parallel;
    solve_opts.replan = prepared.replan;
    solve_opts.keep_going = prepared.keep_going;
    solve_opts.shared_write = prepared.shared_write.clone();
    let cancel = solve_opts.cancel.clone();
    let ctrl_c = tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            cancel.cancel();
        }
    });
    let outcome = if follow_up {
        prepared
            .kernel
            .follow_up(text, &prepared.workdir, solve_opts, &observer)
            .await
    } else {
        prepared
            .kernel
            .solve(text, &prepared.workdir, solve_opts, &observer)
            .await
    };
    ctrl_c.abort();
    Ok(outcome?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aos_core::{MicroUsd, NodeId};
    use aos_kernel::NodeResult;

    #[test]
    fn judge_defaults_to_jev_only_with_a_key() {
        let with = |v: &'static str| move |k: &str| (k == "JEV_API_KEY").then(|| v.to_owned());
        assert_eq!(JudgeChoice::auto(with("k")), JudgeChoice::Jev);
        assert_eq!(JudgeChoice::auto(with(" ")), JudgeChoice::Model);
        assert_eq!(JudgeChoice::auto(|_| None), JudgeChoice::Model);
    }

    #[test]
    fn parallel_is_checked_against_one_to_eight() {
        assert_eq!(check_parallel(1).unwrap(), 1);
        assert_eq!(check_parallel(8).unwrap(), 8);
        assert!(check_parallel(0).is_err());
        assert!(check_parallel(9).is_err());
    }

    #[test]
    fn grants_parse_mcp_tools_and_hosts() {
        let caps = granted(
            &["github/search_code".into(), "fs/*".into()],
            &["crates.io".into()],
        )
        .unwrap();
        assert_eq!(
            caps.0,
            vec![
                Capability::Mcp {
                    server: "github".into(),
                    tool: "search_code".into()
                },
                Capability::Mcp {
                    server: "fs".into(),
                    tool: "*".into()
                },
                Capability::Network {
                    host: "crates.io".into()
                },
            ]
        );
        assert!(!caps.restricts_writes());
        assert_eq!(granted(&[], &[]).unwrap(), CapabilitySet::default());
        for bad in ["github", "/tool", "server/", "a/b/c", "a b/c"] {
            assert!(granted(&[bad.into()], &[]).is_err(), "{bad}");
        }
        for bad in ["", "http://x", "a b"] {
            assert!(granted(&[], &[bad.into()]).is_err(), "{bad}");
        }
    }

    #[test]
    fn exit_code_follows_status() {
        let mut o = SolveOutcome::new(RequestId::new("r").unwrap());
        o.status = SolveStatus::Verified;
        o.verified = true;
        assert_eq!(exit_code(&o), 0);
        o.status = SolveStatus::BudgetExceeded;
        assert_eq!(exit_code(&o), 3);
        o.status = SolveStatus::Cancelled;
        assert_eq!(exit_code(&o), 130);
        o.status = SolveStatus::Failed;
        assert_eq!(exit_code(&o), 1);
    }

    #[test]
    fn summary_counts_only_live_nodes() {
        let mut o = SolveOutcome::new(RequestId::new("r9").unwrap());
        o.status = SolveStatus::Verified;
        o.cost = MicroUsd(1_500_000);
        for (id, passed, replaced) in [("a", false, true), ("b", true, false)] {
            o.nodes.push(NodeResult {
                id: NodeId::new(id).unwrap(),
                title: id.into(),
                attempts: vec![],
                passed,
                replaced,
            });
        }
        assert_eq!(
            summary_line(&o),
            "verified: verified 1/1, total cost $1.500000, request r9"
        );
    }
}
