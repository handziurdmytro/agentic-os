#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use aos_core::{
    Budget, Effort, Event, EventKind, MicroUsd, ModelChoice, ModelRef, NodeId, ProviderId,
    RequestId, Risk, RunEndReason, Rung, SessionId, TaskGraph, TaskNode,
};
use aos_harness::{AgentLoop, CancelToken, RunSpec};
use aos_model::{SpendError, SpendLedger};
use aos_planner::{PlanRequest, Planner, ReplanRequest};
use aos_router::{RouteInput, Router, model_id};
use aos_sandbox::SandboxId;
use aos_store::EventLog;
use aos_verify::{Verdict, Verifier};
use serde::{Deserialize, Serialize};

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error(transparent)]
    Store(#[from] aos_store::Error),
    #[error(transparent)]
    Router(#[from] aos_router::Error),
    #[error(transparent)]
    Verify(#[from] aos_verify::Error),
    #[error(transparent)]
    Planner(#[from] aos_planner::Error),
    #[error("cannot build the agent: {0}")]
    Agent(String),
    #[error("invalid id: {0}")]
    BadId(String),
    #[error("the router chose a rung without a model for an agent node")]
    NoModelRung,
    #[error("request session {0} already has events")]
    RequestExists(RequestId),
}

pub type Result<T> = std::result::Result<T, Error>;

pub const MAX_ESCALATIONS: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SolveStatus {
    Planning,
    Running,
    Verified,
    Failed,
    BudgetExceeded,
    Cancelled,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttemptResult {
    pub session: SessionId,
    pub model: String,
    pub effort: Option<Effort>,
    pub passed: bool,
    pub cost: MicroUsd,
    #[serde(default)]
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeResult {
    pub id: NodeId,
    pub title: String,
    pub attempts: Vec<AttemptResult>,
    pub passed: bool,
    #[serde(default)]
    pub replaced: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SolveOutcome {
    pub request: RequestId,
    pub status: SolveStatus,
    pub nodes: Vec<NodeResult>,
    pub verified: bool,
    pub cost: MicroUsd,
    #[serde(default)]
    pub detail: Option<String>,
}

impl SolveOutcome {
    pub fn new(request: RequestId) -> Self {
        Self {
            request,
            status: SolveStatus::Planning,
            nodes: Vec::new(),
            verified: false,
            cost: MicroUsd(0),
            detail: None,
        }
    }

    pub fn counted(&self) -> impl Iterator<Item = &NodeResult> {
        self.nodes.iter().filter(|n| !n.replaced)
    }

    fn node_mut(&mut self, id: &NodeId) -> Option<&mut NodeResult> {
        self.nodes.iter_mut().rev().find(|n| &n.id == id)
    }

    fn add_nodes(&mut self, graph: &TaskGraph) {
        for n in &graph.nodes {
            self.nodes.push(NodeResult {
                id: n.id.clone(),
                title: n.title.clone(),
                attempts: Vec::new(),
                passed: false,
                replaced: false,
            });
        }
    }
}

pub enum Progress<'a> {
    Event(&'a Event),
    Outcome(&'a SolveOutcome),
}

pub type Observer<'a> = &'a (dyn Fn(Progress<'_>) + Send + Sync);

pub type AgentFactory = Arc<dyn Fn() -> std::result::Result<AgentLoop, String> + Send + Sync>;

pub struct KernelDeps {
    pub planner: Arc<dyn Planner>,
    pub router: Arc<dyn Router>,
    pub verifier: Arc<dyn Verifier>,
    pub sandbox: SandboxId,
    pub log: Arc<dyn EventLog>,
    pub ledger: Arc<SpendLedger>,
    pub provider: ProviderId,
    pub agents: AgentFactory,
}

#[derive(Debug, Clone)]
pub struct SolveOpts {
    pub request: RequestId,
    pub max_turns: u32,
    pub max_output_tokens: u32,
    pub cancel: CancelToken,
}

impl SolveOpts {
    pub fn new(request: RequestId) -> Self {
        Self {
            request,
            max_turns: 30,
            max_output_tokens: 16000,
            cancel: CancelToken::default(),
        }
    }
}

pub struct LocalKernel {
    deps: KernelDeps,
}

enum Stop {
    Budget(String),
    Cancelled,
    Failed(String),
}

impl From<Error> for Stop {
    fn from(e: Error) -> Self {
        match e {
            Error::Planner(aos_planner::Error::Model(aos_model::Error::Spend(
                e @ SpendError::BudgetExceeded { .. },
            ))) => Stop::Budget(e.to_string()),
            other => Stop::Failed(other.to_string()),
        }
    }
}

enum NodeEnd {
    Passed,
    Failed(String),
}

struct Run<'a> {
    deps: &'a KernelDeps,
    opts: &'a SolveOpts,
    text: &'a str,
    workdir: &'a str,
    observer: Observer<'a>,
    session: SessionId,
    seq: u64,
    outcome: SolveOutcome,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

fn task_text(request: &str, node: &TaskNode, previous: Option<&str>) -> String {
    let mut t = format!(
        "Overall request (context only; do just this node):\n{request}\n\nNode {}: {}\n\nGoal:\n{}\n\nAcceptance criteria:\n",
        node.id, node.title, node.goal
    );
    for a in &node.acceptance {
        t.push_str(&format!("- {a}\n"));
    }
    t.push_str("\nThe node is accepted only if every one of these commands exits 0 when run with sh -c from the working directory:\n");
    for v in &node.verify {
        t.push_str(&format!("- {v}\n"));
    }
    if let Some(reason) = previous {
        t.push_str(&format!(
            "\nA previous attempt at this node failed verification:\n{reason}\n"
        ));
    }
    t
}

impl Run<'_> {
    async fn emit(&mut self, node: Option<NodeId>, kind: EventKind) -> Result<()> {
        let event = Event {
            session: self.session.clone(),
            seq: self.seq,
            at_unix_ms: now_ms(),
            node,
            kind,
        };
        self.deps.log.append(vec![event.clone()]).await?;
        self.seq += 1;
        (self.observer)(Progress::Event(&event));
        Ok(())
    }

    fn publish(&self) {
        (self.observer)(Progress::Outcome(&self.outcome));
    }

    fn check_stop(&self) -> std::result::Result<(), Stop> {
        if self.opts.cancel.is_cancelled() {
            return Err(Stop::Cancelled);
        }
        if self.deps.ledger.remaining().0 == 0 {
            return Err(Stop::Budget("the request spend cap is used up".to_owned()));
        }
        Ok(())
    }

    fn plan_request(&self) -> PlanRequest {
        PlanRequest {
            request: self.opts.request.clone(),
            text: self.text.to_owned(),
            budget: Budget::default(),
        }
    }

    async fn drive(&mut self) -> std::result::Result<(), Stop> {
        self.check_stop()?;
        let cancel = self.opts.cancel.clone();
        let planned = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(Stop::Cancelled),
            p = self.deps.planner.plan(self.plan_request()) => p.map_err(Error::from)?,
        };
        self.outcome.cost = self.outcome.cost.saturating_add(planned.cost);
        let mut graph = planned.graph;
        aos_planner::validate(&graph).map_err(|errors| {
            let text: Vec<String> = errors.iter().map(ToString::to_string).collect();
            Stop::Failed(format!("invalid plan: {}", text.join("; ")))
        })?;
        self.outcome.add_nodes(&graph);
        self.outcome.status = SolveStatus::Running;
        self.publish();
        let mut done: BTreeSet<NodeId> = BTreeSet::new();
        let mut replanned = false;
        while let Some(node) = graph.ready(&done).first().map(|n| (*n).clone()) {
            match self.run_node(&node).await? {
                NodeEnd::Passed => {
                    done.insert(node.id.clone());
                }
                NodeEnd::Failed(reason) => {
                    if replanned {
                        return Err(Stop::Failed(format!(
                            "node {} failed after re-planning: {reason}",
                            node.id
                        )));
                    }
                    replanned = true;
                    self.check_stop()?;
                    let request = ReplanRequest {
                        plan: self.plan_request(),
                        graph: graph.clone(),
                        passed: done.iter().cloned().collect(),
                        failed: node.id.clone(),
                        reason: reason.clone(),
                    };
                    let plan = tokio::select! {
                        biased;
                        () = cancel.cancelled() => return Err(Stop::Cancelled),
                        p = self.deps.planner.replan(request) => p.map_err(Error::from)?,
                    };
                    self.outcome.cost = self.outcome.cost.saturating_add(plan.cost);
                    aos_planner::validate_against(&plan.graph, &done).map_err(|errors| {
                        let text: Vec<String> = errors.iter().map(ToString::to_string).collect();
                        Stop::Failed(format!("invalid re-plan: {}", text.join("; ")))
                    })?;
                    for n in &mut self.outcome.nodes {
                        if !n.passed {
                            n.replaced = true;
                        }
                    }
                    graph = plan.graph;
                    self.outcome.add_nodes(&graph);
                    self.publish();
                }
            }
        }
        Ok(())
    }

    async fn run_node(&mut self, node: &TaskNode) -> std::result::Result<NodeEnd, Stop> {
        let mut input = RouteInput {
            kind: node.kind.clone(),
            complexity: node.complexity,
            risk: node.risk,
            irreversible: node.risk == Risk::High,
            kb_pattern: false,
            failed_attempts: 0,
        };
        let mut rung = self.deps.router.route(&input).map_err(Error::from)?;
        let mut previous: Option<String> = None;
        for attempt in 1..=MAX_ESCALATIONS + 1 {
            self.check_stop()?;
            let Rung::Model(choice) = rung else {
                return Err(Error::NoModelRung.into());
            };
            let (passed, reason) = self
                .attempt(node, attempt, choice, previous.as_deref())
                .await?;
            if passed {
                return Ok(NodeEnd::Passed);
            }
            previous = Some(reason);
            if attempt > MAX_ESCALATIONS {
                break;
            }
            input.failed_attempts = input.failed_attempts.saturating_add(1);
            match self
                .deps
                .router
                .escalate(&input, rung)
                .map_err(Error::from)?
            {
                Some(next) => rung = next,
                None => break,
            }
        }
        Ok(NodeEnd::Failed(previous.unwrap_or_default()))
    }

    async fn attempt(
        &mut self,
        node: &TaskNode,
        attempt: usize,
        choice: ModelChoice,
        previous: Option<&str>,
    ) -> std::result::Result<(bool, String), Stop> {
        self.emit(
            Some(node.id.clone()),
            EventKind::NodeRouted {
                choice: Some(choice),
            },
        )
        .await?;
        let model = model_id(choice.tier);
        let session = SessionId::new(format!("{}-{}-{attempt}", self.opts.request, node.id))
            .map_err(|e| Error::BadId(e.to_string()))?;
        let model_ref = ModelRef::new(self.deps.provider.clone(), model)
            .map_err(|e| Error::BadId(e.to_string()))?;
        let agent = (self.deps.agents)()
            .map_err(Error::Agent)?
            .with_cancel(self.opts.cancel.clone());
        let spec = RunSpec {
            session: session.clone(),
            task: task_text(self.text, node, previous),
            model: model_ref,
            effort: Some(choice.effort),
            workdir: self.workdir.to_owned(),
            max_turns: self.opts.max_turns,
            max_output_tokens: self.opts.max_output_tokens,
        };
        let observer = self.observer;
        let forward = move |e: &Event| observer(Progress::Event(e));
        let run = agent.start(spec, &forward).await;
        let mut result = AttemptResult {
            session,
            model: model.to_owned(),
            effort: Some(choice.effort),
            passed: false,
            cost: MicroUsd(0),
            reason: String::new(),
        };
        let early = match run {
            Ok(out) => {
                result.cost = out.spend.cost;
                match out.reason {
                    RunEndReason::Cancelled => Some(Stop::Cancelled),
                    RunEndReason::BudgetExceeded => Some(Stop::Budget(
                        "the request spend cap was reached during an attempt".to_owned(),
                    )),
                    _ => None,
                }
            }
            Err(e) => {
                result.reason = format!("the agent failed: {e}");
                None
            }
        };
        self.outcome.cost = self.outcome.cost.saturating_add(result.cost);
        if let Some(stop) = early {
            result.reason = match &stop {
                Stop::Cancelled => "cancelled".to_owned(),
                Stop::Budget(r) | Stop::Failed(r) => r.clone(),
            };
            self.record(&node.id, result);
            return Err(stop);
        }
        let verdict = if result.reason.is_empty() {
            let cancel = self.opts.cancel.clone();
            let verdict: Verdict = tokio::select! {
                biased;
                () = cancel.cancelled() => {
                    result.reason = "cancelled".to_owned();
                    self.record(&node.id, result);
                    return Err(Stop::Cancelled);
                }
                v = self.deps.verifier.verify(node, &self.deps.sandbox) => v.map_err(Error::from)?,
            };
            for d in &verdict.decisions {
                result.cost = result.cost.saturating_add(d.cost);
                self.outcome.cost = self.outcome.cost.saturating_add(d.cost);
                self.emit(
                    Some(node.id.clone()),
                    EventKind::Decided {
                        question: d.question.clone(),
                        backend: d.backend.clone(),
                        value: serde_json::to_value(&d.value).unwrap_or_default(),
                        probability: d.probability,
                        cost: d.cost,
                    },
                )
                .await?;
            }
            result.passed = verdict.passed;
            result.reason = verdict.reason;
            verdict.passed
        } else {
            false
        };
        self.emit(
            Some(node.id.clone()),
            EventKind::Verified {
                passed: verdict,
                reason: (!result.reason.is_empty()).then(|| result.reason.clone()),
            },
        )
        .await?;
        let reason = result.reason.clone();
        self.record(&node.id, result);
        Ok((verdict, reason))
    }

    fn record(&mut self, id: &NodeId, result: AttemptResult) {
        let passed = result.passed;
        if let Some(n) = self.outcome.node_mut(id) {
            n.attempts.push(result);
            n.passed = passed;
        }
        self.publish();
    }
}

impl LocalKernel {
    pub fn new(deps: KernelDeps) -> Self {
        Self { deps }
    }

    pub async fn solve(
        &self,
        text: &str,
        workdir: &str,
        opts: SolveOpts,
        observer: Observer<'_>,
    ) -> Result<SolveOutcome> {
        let session =
            SessionId::new(opts.request.as_str()).map_err(|e| Error::BadId(e.to_string()))?;
        if self.deps.log.next_seq(&session).await? != 0 {
            return Err(Error::RequestExists(opts.request.clone()));
        }
        let mut run = Run {
            deps: &self.deps,
            opts: &opts,
            text,
            workdir,
            observer,
            session,
            seq: 0,
            outcome: SolveOutcome::new(opts.request.clone()),
        };
        run.emit(
            None,
            EventKind::RequestReceived {
                request: opts.request.clone(),
                text: text.to_owned(),
            },
        )
        .await?;
        run.publish();
        let (status, reason, detail) = match run.drive().await {
            Ok(()) => (SolveStatus::Verified, RunEndReason::Completed, None),
            Err(Stop::Cancelled) => (SolveStatus::Cancelled, RunEndReason::Cancelled, None),
            Err(Stop::Budget(d)) => (
                SolveStatus::BudgetExceeded,
                RunEndReason::BudgetExceeded,
                Some(d),
            ),
            Err(Stop::Failed(d)) => (SolveStatus::Failed, RunEndReason::Error, Some(d)),
        };
        run.outcome.status = status;
        run.outcome.verified =
            status == SolveStatus::Verified && run.outcome.counted().all(|n| n.passed);
        run.outcome.detail = detail.clone();
        let ended = run.emit(None, EventKind::RunEnded { reason, detail }).await;
        run.publish();
        ended?;
        Ok(run.outcome)
    }
}
