#![forbid(unsafe_code)]

mod card;
mod distributed;
mod parallel;
mod scope_guard;

pub use card::{
    BOOKKEEPING_WRITE, Backlog, BacklogFilter, CardAttempt, CardScope, SkippedCard, TaskCard,
    backlog_graph, backlog_request_text, card_floor, card_graph, card_node, card_request_text,
    select_backlog, tier_of_model,
};
pub use distributed::{
    ATTEMPTS_SUBJECT, AttemptBudget, AttemptJob, AttemptKey, AttemptReport, AttemptRunner,
    BusRunner, LocalRunner, NO_GATEWAY, RESULTS_PREFIX, RemoteTools, SessionToken, Subjects,
    TokenIssuer, WORKER_LOST, Worker, WorkerConfig, results_subject, wake_session,
};
pub use parallel::{MAX_PARALLEL, lane_write, scopes_may_overlap};

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use aos_context::{ContextAssembler, ContextPack, ContextQuery};
use aos_core::{
    Budget, CapabilitySet, Complexity, ContextItemRef, Effort, Event, EventKind, MicroUsd,
    ModelChoice, ModelRef, NodeId, PlannedNode, ProviderId, RequestId, Risk, RunEndReason, Rung,
    SessionId, TaskGraph, TaskNode, Tier,
};
use aos_harness::{AgentLoop, CancelToken, RunSpec};
use aos_librarian::{AttemptNote, LessonInput, LessonReport, Librarian, NodeNote};
use aos_model::{
    ChoiceOption, Decider, Decision, DecisionValue, ModelProvider, Question, QuestionKind,
    SpendError, SpendLedger,
};
use aos_planner::{PlanRequest, Planner, ReplanRequest};
use aos_router::{RouteInput, RouteReason, RouteSource, Router, model_id};
use aos_sandbox::{Sandbox, SandboxId, SandboxSpec};
use aos_store::EventLog;
use aos_verify::{CheckResult, Verdict, Verifier};
use futures_util::StreamExt;
use futures_util::stream::FuturesUnordered;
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
    #[error("request {0} not found")]
    RequestNotFound(RequestId),
    #[error("request {0} has not ended: it is still running or was interrupted")]
    RequestNotEnded(RequestId),
    #[error("attempt runner: {0}")]
    Runner(String),
    #[error(transparent)]
    Bus(#[from] aos_bus::Error),
    #[error("task card: {0}")]
    Card(String),
}

pub type Result<T> = std::result::Result<T, Error>;

pub const MAX_ESCALATIONS: usize = 2;

pub const REPLAN_THRESHOLD: f64 = 0.6;

pub const COMPLEXITY_THRESHOLD: f64 = 0.8;

pub const COMPLEXITY_LEVELS: [&str; 5] = [
    "1 trivial edit",
    "2 small change in one file",
    "3 moderate change across a few files",
    "4 complex multi-file change",
    "5 hard multi-file design",
];

const MAX_TAIL_EVIDENCE_BYTES: usize = 8_000;

const REQUEST_CAP_STOP: &str = "the request spend cap was reached during an attempt";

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

    fn start_round(&mut self) {
        for n in &mut self.nodes {
            if !n.passed {
                n.replaced = true;
            }
        }
        self.status = SolveStatus::Planning;
        self.verified = false;
        self.detail = None;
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

#[derive(Clone, Copy)]
pub enum Progress<'a> {
    Event(&'a Event),
    Outcome(&'a SolveOutcome),
    NodeEnded(&'a NodeResult),
}

pub type Observer<'a> = &'a (dyn Fn(Progress<'_>) + Send + Sync);

pub struct AttemptEnv<'a> {
    pub caps: &'a CapabilitySet,
    pub sandbox: &'a SandboxId,
    pub root: &'a Path,
    pub ledger: &'a Arc<SpendLedger>,
    pub tools: &'a [Arc<dyn aos_tools::Tool>],
}

pub type AgentFactory =
    Arc<dyn Fn(&AttemptEnv<'_>) -> std::result::Result<AgentLoop, String> + Send + Sync>;

#[derive(Clone)]
pub struct WorktreeDeps {
    pub sandbox: Arc<dyn Sandbox>,
    pub spec: SandboxSpec,
    pub dir: PathBuf,
}

pub struct KernelDeps {
    pub planner: Arc<dyn Planner>,
    pub router: Arc<dyn Router>,
    pub verifier: Arc<dyn Verifier>,
    pub sandbox: SandboxId,
    pub log: Arc<dyn EventLog>,
    pub ledger: Arc<SpendLedger>,
    pub provider: ProviderId,
    pub pricing: Option<Arc<dyn ModelProvider>>,
    pub agents: AgentFactory,
    pub context: Option<Arc<dyn ContextAssembler>>,
}

pub const CONTEXT_BUDGET_HAIKU: u64 = 8_000;

pub const CONTEXT_BUDGET_SONNET: u64 = 16_000;

pub const CONTEXT_BUDGET_OPUS: u64 = 24_000;

pub const CONTEXT_BUDGET_FABLE: u64 = 32_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextBudgets {
    pub haiku: u64,
    pub sonnet: u64,
    pub opus: u64,
    pub fable: u64,
}

impl Default for ContextBudgets {
    fn default() -> Self {
        Self {
            haiku: CONTEXT_BUDGET_HAIKU,
            sonnet: CONTEXT_BUDGET_SONNET,
            opus: CONTEXT_BUDGET_OPUS,
            fable: CONTEXT_BUDGET_FABLE,
        }
    }
}

impl ContextBudgets {
    pub fn for_tier(&self, tier: Tier) -> u64 {
        match tier {
            Tier::Haiku => self.haiku,
            Tier::Sonnet => self.sonnet,
            Tier::Opus => self.opus,
            Tier::Fable => self.fable,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SolveOpts {
    pub request: RequestId,
    pub max_turns: u32,
    pub max_output_tokens: u32,
    pub cancel: CancelToken,
    pub rust_gate: bool,
    pub expected_cost: fn(&ModelChoice) -> MicroUsd,
    pub attempt_multiplier: u64,
    pub attempt_input_tokens: u64,
    pub context_budgets: ContextBudgets,
    pub granted: CapabilitySet,
    pub parallel: usize,
    pub replan: bool,
    pub keep_going: bool,
    pub shared_write: Vec<String>,
}

pub const ATTEMPT_MULTIPLIER: u64 = 3;

pub const ATTEMPT_INPUT_TOKENS: u64 = 20_000;

pub const CONTEXT_INPUT_OVERHEAD: u64 = 8_000;

pub fn attempt_input(opts: &SolveOpts, tier: Tier) -> u64 {
    match opts.context_budgets.for_tier(tier) {
        0 => opts.attempt_input_tokens,
        budget => opts
            .attempt_input_tokens
            .max(budget.saturating_add(CONTEXT_INPUT_OVERHEAD)),
    }
}

pub fn default_expected_cost(choice: &ModelChoice) -> MicroUsd {
    aos_router::default_rung_cost(choice)
}

pub fn worst_case_single_call(
    provider: Option<&dyn ModelProvider>,
    choice: &ModelChoice,
    input_tokens: u64,
    max_output_tokens: u32,
) -> MicroUsd {
    provider
        .and_then(|p| {
            p.worst_case_cost(
                model_id(choice.tier),
                input_tokens,
                max_output_tokens,
                choice.advisor.map(model_id),
            )
        })
        .unwrap_or(MicroUsd(0))
}

pub fn attempt_cap(
    opts: &SolveOpts,
    provider: Option<&dyn ModelProvider>,
    choice: &ModelChoice,
    remaining: MicroUsd,
) -> MicroUsd {
    let worst = worst_case_single_call(
        provider,
        choice,
        attempt_input(opts, choice.tier),
        opts.max_output_tokens,
    );
    let typical = MicroUsd(
        (opts.expected_cost)(choice)
            .0
            .saturating_mul(opts.attempt_multiplier),
    );
    worst.max(typical).min(remaining)
}

fn after_budget_stop(stop: &str, verdict: &str) -> String {
    if verdict.is_empty() {
        format!("{stop}; verify passed")
    } else {
        format!("{stop}; {verdict}")
    }
}

fn usd(cost: MicroUsd) -> String {
    format!("${}.{:04}", cost.0 / 1_000_000, (cost.0 % 1_000_000) / 100)
}

pub const RUST_FMT_CHECK: &str = "cargo fmt --check";

pub const RUST_CLIPPY_CHECK: &str = "cargo clippy --all-targets -- -D warnings";

fn has_fmt_check(c: &str) -> bool {
    let c = c.trim();
    c.starts_with("cargo fmt") && c.contains("--check")
}

fn has_clippy_gate(c: &str) -> bool {
    let c = c.trim();
    c.starts_with("cargo clippy") && c.contains("-D warnings")
}

fn with_rust_gate(node: &TaskNode) -> TaskNode {
    let mut n = node.clone();
    if !n.verify.iter().any(|c| has_fmt_check(c)) {
        n.verify.push(RUST_FMT_CHECK.to_owned());
    }
    if !n.verify.iter().any(|c| has_clippy_gate(c)) {
        n.verify.push(RUST_CLIPPY_CHECK.to_owned());
    }
    n
}

impl SolveOpts {
    pub fn new(request: RequestId) -> Self {
        Self {
            request,
            max_turns: 30,
            max_output_tokens: 16000,
            cancel: CancelToken::default(),
            rust_gate: true,
            expected_cost: default_expected_cost,
            attempt_multiplier: ATTEMPT_MULTIPLIER,
            attempt_input_tokens: ATTEMPT_INPUT_TOKENS,
            context_budgets: ContextBudgets::default(),
            granted: CapabilitySet::default(),
            parallel: 1,
            replan: true,
            keep_going: false,
            shared_write: Vec::new(),
        }
    }
}

pub struct LocalKernel {
    deps: KernelDeps,
    decider: Option<Arc<dyn Decider>>,
    librarian: Option<Arc<dyn Librarian>>,
    worktrees: Option<WorktreeDeps>,
    runner: Option<Arc<dyn AttemptRunner>>,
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
    decider: Option<Arc<dyn Decider>>,
    session: SessionId,
    seq: tokio::sync::Mutex<u64>,
    outcome: Mutex<SolveOutcome>,
    earlier: BTreeSet<NodeId>,
    earlier_passed: BTreeSet<NodeId>,
    librarian: Option<Arc<dyn Librarian>>,
    round_start: usize,
    round_kinds: BTreeMap<NodeId, String>,
    worktrees: Option<&'a WorktreeDeps>,
    cancel: CancelToken,
    lanes: Option<parallel::Lanes>,
    runner: Option<Arc<dyn AttemptRunner>>,
}

struct Slot<'a> {
    sandbox: &'a SandboxId,
    root: &'a Path,
    place: Option<&'a parallel::Place>,
}

struct Plan {
    cap: MicroUsd,
    remaining: MicroUsd,
    tag: AttemptTag,
    rust_gate: bool,
}

struct AttemptTag {
    kind: String,
    planned_complexity: u8,
    complexity: u8,
    advisor: Option<Tier>,
    budget: MicroUsd,
}

struct Tried {
    passed: bool,
    reason: String,
    checks: Vec<CheckResult>,
}

fn option(name: &str, what: &str) -> ChoiceOption {
    ChoiceOption {
        name: name.to_owned(),
        what: what.to_owned(),
        not_for: None,
        examples: Vec::new(),
    }
}

fn probability_of(d: &Decision, name: &str) -> f64 {
    if let Some(p) = d.probabilities.get(name) {
        return *p;
    }
    match &d.value {
        DecisionValue::Choice(c) if c == name => d.probability,
        _ => 0.0,
    }
}

fn cut(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn node_evidence(node: &TaskNode) -> Vec<String> {
    let acceptance: Vec<String> = node.acceptance.iter().map(|a| format!("- {a}")).collect();
    vec![
        format!("Title: {}", node.title),
        format!("Goal:\n{}", node.goal),
        format!("Acceptance criteria:\n{}", acceptance.join("\n")),
    ]
}

fn complexity_question(node: &TaskNode) -> Question {
    Question {
        name: "complexity".to_owned(),
        kind: QuestionKind::Score {
            levels: COMPLEXITY_LEVELS.iter().map(|l| (*l).to_owned()).collect(),
        },
        prompt: "How hard is this task node for a coding agent?".to_owned(),
        evidence: node_evidence(node),
    }
}

fn next_step_question(node: &TaskNode, reason: &str, checks: &[CheckResult]) -> Question {
    let mut evidence = node_evidence(node);
    evidence.remove(0);
    evidence.push(format!("Why the attempt failed:\n{reason}"));
    let tails: Vec<String> = checks
        .iter()
        .map(|c| {
            let state = if c.passed { "passed" } else { "failed" };
            format!("$ {} ({state})\n{}", c.command, c.output_tail)
        })
        .collect();
    if !tails.is_empty() {
        evidence.push(format!(
            "Check output tails:\n{}",
            cut(&tails.join("\n"), MAX_TAIL_EVIDENCE_BYTES)
        ));
    }
    Question {
        name: "next_step".to_owned(),
        kind: QuestionKind::Choice {
            options: vec![
                option(
                    "retry_higher",
                    "the approach is right, a stronger model can finish it",
                ),
                option(
                    "replan",
                    "the node itself is wrong, too big, or blocked by missing work",
                ),
            ],
        },
        prompt: "An attempt at this task node failed verification. What should happen next?"
            .to_owned(),
        evidence,
    }
}

fn routed_complexity(planner: Complexity, decided: &aos_model::Result<Decision>) -> Complexity {
    let Ok(d) = decided else {
        return planner;
    };
    let DecisionValue::Score(index) = d.value else {
        return planner;
    };
    let level = index.saturating_add(1);
    if d.probability >= COMPLEXITY_THRESHOLD && level >= planner.get().saturating_add(2) {
        Complexity::new(level).unwrap_or(planner)
    } else {
        planner
    }
}

fn planned_event(graph: &TaskGraph, cost: MicroUsd, replan: bool, accepted: bool) -> EventKind {
    EventKind::Planned {
        nodes: graph
            .nodes
            .iter()
            .map(|n| PlannedNode {
                id: n.id.clone(),
                title: n.title.clone(),
            })
            .collect(),
        cost,
        replan,
        accepted,
    }
}

pub fn outcome_from_events(request: &RequestId, events: &[Event]) -> SolveOutcome {
    let mut outcome = SolveOutcome::new(request.clone());
    let mut in_attempt = false;
    let mut attempt_decided = MicroUsd(0);
    let mut ended = false;
    for e in events {
        match &e.kind {
            EventKind::Planned {
                nodes,
                cost,
                replan,
                accepted,
            } => {
                outcome.cost = outcome.cost.saturating_add(*cost);
                if *accepted {
                    if *replan {
                        for n in &mut outcome.nodes {
                            if !n.passed {
                                n.replaced = true;
                            }
                        }
                    }
                    for n in nodes {
                        outcome.nodes.push(NodeResult {
                            id: n.id.clone(),
                            title: n.title.clone(),
                            attempts: Vec::new(),
                            passed: false,
                            replaced: false,
                        });
                    }
                    outcome.status = SolveStatus::Running;
                }
            }
            EventKind::NodeRouted { .. } => {
                in_attempt = true;
                attempt_decided = MicroUsd(0);
            }
            EventKind::Decided { cost, .. } => {
                if in_attempt {
                    attempt_decided = attempt_decided.saturating_add(*cost);
                } else {
                    outcome.cost = outcome.cost.saturating_add(*cost);
                }
            }
            EventKind::AttemptRecorded {
                session,
                model,
                effort,
                passed,
                cost,
                reason,
                ..
            } => {
                in_attempt = false;
                outcome.cost = outcome.cost.saturating_add(*cost);
                if let Some(n) = e.node.as_ref().and_then(|id| outcome.node_mut(id)) {
                    n.attempts.push(AttemptResult {
                        session: session.clone(),
                        model: model.clone(),
                        effort: *effort,
                        passed: *passed,
                        cost: *cost,
                        reason: reason.clone(),
                    });
                    n.passed = *passed;
                }
            }
            EventKind::LessonsRecorded { cost, .. } => {
                outcome.cost = outcome.cost.saturating_add(*cost);
            }
            EventKind::FollowUpReceived { .. } => {
                ended = false;
                outcome.start_round();
            }
            EventKind::RunEnded { reason, detail } => {
                ended = true;
                outcome.detail = detail.clone();
                outcome.status = match reason {
                    RunEndReason::Completed => SolveStatus::Verified,
                    RunEndReason::Cancelled => SolveStatus::Cancelled,
                    RunEndReason::BudgetExceeded => SolveStatus::BudgetExceeded,
                    _ => SolveStatus::Failed,
                };
            }
            _ => {}
        }
    }
    if in_attempt {
        outcome.cost = outcome.cost.saturating_add(attempt_decided);
    }
    if !ended {
        outcome.status = SolveStatus::Failed;
        outcome.detail = Some("interrupted".to_owned());
    }
    outcome.verified =
        outcome.status == SolveStatus::Verified && outcome.counted().all(|n| n.passed);
    outcome
}

fn failed_detail(failures: &[(NodeId, String)]) -> String {
    match failures {
        [(id, reason)] => format!("node {id} failed and re-planning is off: {reason}"),
        _ => {
            let ids: Vec<&str> = failures.iter().map(|(id, _)| id.as_str()).collect();
            let each: Vec<String> = failures
                .iter()
                .map(|(id, reason)| format!("node {id}: {}", cut(reason.trim(), 500)))
                .collect();
            format!(
                "nodes {} failed and re-planning is off; {}",
                ids.join(", "),
                each.join("; ")
            )
        }
    }
}

fn check_plan(
    graph: &TaskGraph,
    taken: &BTreeSet<NodeId>,
    done: &BTreeSet<NodeId>,
) -> std::result::Result<(), Vec<String>> {
    let mut issues: Vec<String> = match aos_planner::validate_against(graph, taken) {
        Ok(()) => Vec::new(),
        Err(errors) => errors.iter().map(ToString::to_string).collect(),
    };
    for n in &graph.nodes {
        for d in &n.deps {
            if taken.contains(d) && !done.contains(d) {
                issues.push(format!(
                    "node {} depends on earlier node {d}, which did not pass",
                    n.id
                ));
            }
        }
    }
    if issues.is_empty() {
        Ok(())
    } else {
        Err(issues)
    }
}

fn follow_up_text(
    original: &str,
    earlier: &[String],
    outcome: &SolveOutcome,
    text: &str,
) -> String {
    let mut t = format!("Original request:\n{original}\n");
    if !earlier.is_empty() {
        t.push_str("\nEarlier follow-ups, in order:\n");
        for f in earlier {
            t.push_str(&format!("- {f}\n"));
        }
    }
    t.push_str("\nNodes already run for this request (their ids are taken: give new nodes new ids; deps may name only passed nodes):\n");
    for n in &outcome.nodes {
        let state = if n.passed { "passed" } else { "not passed" };
        t.push_str(&format!("- {}: {} ({state})\n", n.id, n.title));
    }
    t.push_str(&format!(
        "\nFollow-up request (plan only the work it asks for, on top of what passed):\n{text}\n"
    ));
    t
}

pub async fn request_workdir(log: &dyn EventLog, request: &RequestId) -> Result<Option<String>> {
    let session = SessionId::new(request.as_str()).map_err(|e| Error::BadId(e.to_string()))?;
    let events = log.read(&session, 0).await?;
    let Some(EventKind::RequestReceived { workdir, .. }) = events.first().map(|e| &e.kind) else {
        return Err(Error::RequestNotFound(request.clone()));
    };
    if !workdir.is_empty() {
        return Ok(Some(workdir.clone()));
    }
    for e in &events {
        if let EventKind::AttemptRecorded { session, .. } = &e.kind {
            let attempt = log.read(session, 0).await?;
            if let Some(EventKind::SessionStarted { workdir, .. }) =
                attempt.first().map(|e| &e.kind)
            {
                return Ok(Some(workdir.clone()));
            }
        }
    }
    Ok(None)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

fn task_text(
    request: &str,
    node: &TaskNode,
    previous: Option<&str>,
    context: Option<&ContextPack>,
) -> String {
    let mut t = format!("Overall request (context only; do just this node):\n{request}\n\n");
    if let Some(pack) = context.filter(|p| !p.items.is_empty()) {
        t.push_str(&pack.render());
    }
    t.push_str(&format!(
        "Node {}: {}\n\nGoal:\n{}\n\nAcceptance criteria:\n",
        node.id, node.title, node.goal
    ));
    for a in &node.acceptance {
        t.push_str(&format!("- {a}\n"));
    }
    t.push_str("\nThe node is accepted only if every one of these commands exits 0 when run with sh -c from the working directory:\n");
    for v in &node.verify {
        t.push_str(&format!("- {v}\n"));
    }
    if !node.scope.write.is_empty() {
        t.push_str("\nWrite only paths matching these repository-relative globs; writes elsewhere are refused or need the user's approval:\n");
        for w in &node.scope.write {
            t.push_str(&format!("- {w}\n"));
        }
    }
    if let Some(reason) = previous {
        t.push_str(&format!(
            "\nA previous attempt at this node failed verification:\n{reason}\n"
        ));
    }
    t
}

impl Run<'_> {
    fn out(&self) -> MutexGuard<'_, SolveOutcome> {
        self.outcome.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn add_cost(&self, cost: MicroUsd) {
        let mut o = self.out();
        o.cost = o.cost.saturating_add(cost);
    }

    async fn emit(&self, node: Option<NodeId>, kind: EventKind) -> Result<()> {
        let mut seq = self.seq.lock().await;
        let event = Event {
            session: self.session.clone(),
            seq: *seq,
            at_unix_ms: now_ms(),
            node,
            kind,
        };
        self.deps.log.append(vec![event.clone()]).await?;
        *seq += 1;
        (self.observer)(Progress::Event(&event));
        Ok(())
    }

    async fn ask(
        &self,
        q: &Question,
    ) -> std::result::Result<Option<aos_model::Result<Decision>>, Stop> {
        let Some(decider) = self.decider.clone() else {
            return Ok(None);
        };
        let cancel = self.cancel.clone();
        let decided = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(Stop::Cancelled),
            d = decider.decide(q) => d,
        };
        if let Ok(d) = &decided {
            self.add_cost(d.cost);
        }
        Ok(Some(decided))
    }

    async fn log_decision(
        &self,
        node: &NodeId,
        q: &Question,
        decided: &aos_model::Result<Decision>,
        extra: serde_json::Value,
    ) -> Result<()> {
        let backend = self
            .decider
            .as_ref()
            .map(|d| d.name().to_owned())
            .unwrap_or_default();
        let (backend, mut value, probability, cost) = match decided {
            Ok(d) => (
                d.backend.clone(),
                serde_json::to_value(&d.value).unwrap_or_default(),
                d.probability,
                d.cost,
            ),
            Err(e) => (
                backend,
                serde_json::json!({"kind": "error", "value": e.to_string()}),
                0.0,
                MicroUsd(0),
            ),
        };
        if let (Some(v), serde_json::Value::Object(extra)) = (value.as_object_mut(), extra) {
            v.extend(extra);
        }
        self.emit(
            Some(node.clone()),
            EventKind::Decided {
                question: q.name.clone(),
                backend,
                value,
                probability,
                cost,
            },
        )
        .await
    }

    async fn checked_complexity(&self, node: &TaskNode) -> std::result::Result<Complexity, Stop> {
        let planner = node.complexity;
        if planner.get() >= 4 {
            return Ok(planner);
        }
        let q = complexity_question(node);
        let Some(decided) = self.ask(&q).await? else {
            return Ok(planner);
        };
        let routed = routed_complexity(planner, &decided);
        let level = match &decided {
            Ok(Decision {
                value: DecisionValue::Score(i),
                ..
            }) => Some(i.saturating_add(1)),
            _ => None,
        };
        let extra = serde_json::json!({
            "planner": planner.get(),
            "decided": level,
            "routed": routed.get(),
        });
        self.log_decision(&node.id, &q, &decided, extra).await?;
        Ok(routed)
    }

    async fn wants_replan(
        &self,
        node: &TaskNode,
        tried: &Tried,
    ) -> std::result::Result<bool, Stop> {
        let q = next_step_question(node, &tried.reason, &tried.checks);
        let Some(decided) = self.ask(&q).await? else {
            return Ok(false);
        };
        let replan = decided
            .as_ref()
            .is_ok_and(|d| probability_of(d, "replan") >= REPLAN_THRESHOLD);
        let extra = serde_json::json!({ "replan": replan });
        self.log_decision(&node.id, &q, &decided, extra).await?;
        Ok(replan)
    }

    async fn finish(mut self, result: std::result::Result<(), Stop>) -> Result<SolveOutcome> {
        let (status, reason, detail) = match result {
            Ok(()) => (SolveStatus::Verified, RunEndReason::Completed, None),
            Err(Stop::Cancelled) => (SolveStatus::Cancelled, RunEndReason::Cancelled, None),
            Err(Stop::Budget(d)) => (
                SolveStatus::BudgetExceeded,
                RunEndReason::BudgetExceeded,
                Some(d),
            ),
            Err(Stop::Failed(d)) => (SolveStatus::Failed, RunEndReason::Error, Some(d)),
        };
        {
            let mut o = self.out();
            o.status = status;
            o.verified = status == SolveStatus::Verified && o.counted().all(|n| n.passed);
            o.detail = detail.clone();
        }
        if matches!(reason, RunEndReason::Completed | RunEndReason::Error) {
            self.lessons(reason == RunEndReason::Error).await;
        }
        let ended = self
            .emit(None, EventKind::RunEnded { reason, detail })
            .await;
        self.publish();
        ended?;
        Ok(self.outcome.into_inner().unwrap_or_else(|e| e.into_inner()))
    }

    fn publish(&self) {
        let o = self.out();
        (self.observer)(Progress::Outcome(&o));
    }

    fn node_ended(&self, id: &NodeId) {
        let ended = self.out().node_mut(id).map(|n| n.clone());
        if let Some(n) = ended {
            (self.observer)(Progress::NodeEnded(&n));
        }
    }

    fn keeps_going(&self) -> bool {
        self.opts.keep_going && !self.opts.replan
    }

    fn add_round_nodes(&mut self, graph: &TaskGraph) {
        self.out().add_nodes(graph);
        for n in &graph.nodes {
            self.round_kinds.insert(n.id.clone(), n.kind.clone());
        }
    }

    fn lesson_input(&self) -> LessonInput {
        let o = self.out();
        let nodes = o
            .nodes
            .iter()
            .skip(self.round_start)
            .map(|n| NodeNote {
                id: n.id.to_string(),
                title: n.title.clone(),
                kind: self.round_kinds.get(&n.id).cloned().unwrap_or_default(),
                attempts: n
                    .attempts
                    .iter()
                    .map(|a| AttemptNote {
                        session: a.session.to_string(),
                        model: a.model.clone(),
                        tier: aos_core::tier_from_model_id(&a.model),
                        effort: a.effort,
                        passed: a.passed,
                        reason: a.reason.clone(),
                    })
                    .collect(),
            })
            .collect();
        LessonInput {
            request: self.opts.request.to_string(),
            text: self.text.to_owned(),
            nodes,
        }
    }

    async fn lessons(&mut self, round_failed: bool) {
        let Some(librarian) = self.librarian.clone() else {
            return;
        };
        let input = self.lesson_input();
        let attempts = input.nodes.iter().any(|n| !n.attempts.is_empty());
        let failed = input.nodes.iter().any(NodeNote::failed);
        if !(failed || (round_failed && attempts)) {
            return;
        }
        let remaining = self.deps.ledger.remaining();
        let cancel = self.opts.cancel.clone();
        let report = tokio::select! {
            biased;
            () = cancel.cancelled() => LessonReport {
                error: Some("cancelled".to_owned()),
                ..LessonReport::default()
            },
            r = librarian.record(input, remaining) => r.unwrap_or_else(|e| LessonReport {
                error: Some(e.to_string()),
                ..LessonReport::default()
            }),
        };
        self.add_cost(report.cost);
        let _ = self
            .emit(
                None,
                EventKind::LessonsRecorded {
                    written: report.written,
                    updated: report.updated,
                    dropped: report.dropped,
                    cost: report.cost,
                    error: report.error,
                },
            )
            .await;
    }

    fn check_stop(&self) -> std::result::Result<(), Stop> {
        if self.cancel.is_cancelled() {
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
            passed: self.earlier_passed.iter().cloned().collect(),
            repo_map: aos_planner::repo_map(
                std::path::Path::new(self.workdir),
                aos_planner::DEFAULT_MAP_BYTES,
            )
            .text,
        }
    }

    async fn drive_all(&mut self) -> std::result::Result<(), Stop> {
        let remote = self.runner.is_some();
        if let Some(w) = self.worktrees {
            self.lanes = parallel::Lanes::open(
                w,
                self.workdir,
                &self.opts.request,
                self.opts.parallel,
                remote,
            )
            .await;
        }
        if remote && self.lanes.is_none() {
            return Err(Stop::Failed(
                "distributed attempts need worktrees and the workdir at the top level of a git repo"
                    .to_owned(),
            ));
        }
        if self.lanes.is_some() {
            self.cancel = CancelToken::default();
        }
        let user = self.opts.cancel.clone();
        let inner = self.cancel.clone();
        let forward = async move {
            user.cancelled().await;
            inner.cancel();
            std::future::pending::<()>().await;
        };
        let result = tokio::select! {
            r = self.drive() => r,
            () = forward => Err(Stop::Cancelled),
        };
        if let Some(runner) = &self.runner {
            runner.finish(&self.opts.request).await;
        }
        self.lanes = None;
        result
    }

    async fn drive(&mut self) -> std::result::Result<(), Stop> {
        self.check_stop()?;
        let cancel = self.cancel.clone();
        let planned = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(Stop::Cancelled),
            p = self.deps.planner.plan(self.plan_request()) => p.map_err(Error::from)?,
        };
        self.add_cost(planned.cost);
        let mut graph = planned.graph;
        let valid = check_plan(&graph, &self.earlier, &self.earlier_passed);
        self.emit(
            None,
            planned_event(&graph, planned.cost, false, valid.is_ok()),
        )
        .await?;
        valid.map_err(|issues| Stop::Failed(format!("invalid plan: {}", issues.join("; "))))?;
        self.add_round_nodes(&graph);
        self.out().status = SolveStatus::Running;
        self.publish();
        let mut done: BTreeSet<NodeId> = self.earlier_passed.clone();
        let mut replanned = false;
        loop {
            let failures = match self.lanes.as_ref().map(|l| l.width) {
                Some(width) => {
                    self.run_parallel(&graph, &mut done, replanned, width)
                        .await?
                }
                None => self.run_sequential(&graph, &mut done, replanned).await?,
            };
            let Some((failed, reason)) = failures.first().cloned() else {
                return Ok(());
            };
            if replanned {
                return Err(Stop::Failed(format!(
                    "node {failed} failed after re-planning: {reason}"
                )));
            }
            if !self.opts.replan {
                return Err(Stop::Failed(failed_detail(&failures)));
            }
            replanned = true;
            self.check_stop()?;
            let request = ReplanRequest {
                plan: self.plan_request(),
                graph: graph.clone(),
                passed: done.iter().cloned().collect(),
                failed,
                reason,
            };
            let plan = tokio::select! {
                biased;
                () = cancel.cancelled() => return Err(Stop::Cancelled),
                p = self.deps.planner.replan(request) => p.map_err(Error::from)?,
            };
            self.add_cost(plan.cost);
            let taken: BTreeSet<NodeId> = done.union(&self.earlier).cloned().collect();
            let valid = check_plan(&plan.graph, &taken, &done);
            self.emit(
                None,
                planned_event(&plan.graph, plan.cost, true, valid.is_ok()),
            )
            .await?;
            valid.map_err(|issues| {
                Stop::Failed(format!("invalid re-plan: {}", issues.join("; ")))
            })?;
            for n in &mut self.out().nodes {
                if !n.passed {
                    n.replaced = true;
                }
            }
            graph = plan.graph;
            self.add_round_nodes(&graph);
            self.publish();
        }
    }

    async fn run_sequential(
        &self,
        graph: &TaskGraph,
        done: &mut BTreeSet<NodeId>,
        replanned: bool,
    ) -> std::result::Result<Vec<(NodeId, String)>, Stop> {
        let mut failures: Vec<(NodeId, String)> = Vec::new();
        while let Some(node) = graph
            .ready(done)
            .into_iter()
            .find(|n| !failures.iter().any(|(f, _)| f == &n.id))
            .cloned()
        {
            match self.run_node(&node, replanned).await? {
                NodeEnd::Passed => {
                    done.insert(node.id.clone());
                    self.node_ended(&node.id);
                }
                NodeEnd::Failed(reason) => {
                    self.node_ended(&node.id);
                    failures.push((node.id, reason));
                    if !self.keeps_going() {
                        break;
                    }
                }
            }
        }
        Ok(failures)
    }

    async fn run_parallel(
        &self,
        graph: &TaskGraph,
        done: &mut BTreeSet<NodeId>,
        replanned: bool,
        width: usize,
    ) -> std::result::Result<Vec<(NodeId, String)>, Stop> {
        let mut running = FuturesUnordered::new();
        let mut active: Vec<(NodeId, Vec<String>)> = Vec::new();
        let mut started: BTreeSet<NodeId> = BTreeSet::new();
        let mut failures: Vec<(NodeId, String)> = Vec::new();
        let mut stop: Option<Stop> = None;
        let keep_going = self.keeps_going();
        loop {
            if stop.is_none() && (failures.is_empty() || keep_going) {
                for node in graph.ready(done) {
                    if active.len() >= width {
                        break;
                    }
                    let write = lane_write(&node.scope.write, &self.opts.shared_write);
                    if started.contains(&node.id)
                        || active.iter().any(|(_, w)| scopes_may_overlap(w, &write))
                    {
                        continue;
                    }
                    started.insert(node.id.clone());
                    active.push((node.id.clone(), write));
                    let node = node.clone();
                    running.push(async move {
                        let end = self.run_node(&node, replanned).await;
                        (node.id, end)
                    });
                }
            }
            let Some((id, end)) = running.next().await else {
                break;
            };
            active.retain(|(a, _)| a != &id);
            match end {
                Ok(NodeEnd::Passed) => {
                    self.node_ended(&id);
                    done.insert(id);
                }
                Ok(NodeEnd::Failed(reason)) => {
                    self.node_ended(&id);
                    failures.push((id, reason));
                }
                Err(s) => {
                    if stop.is_none() {
                        stop = Some(s);
                        self.cancel.cancel();
                    }
                }
            }
        }
        match stop {
            Some(s) => Err(s),
            None => Ok(failures),
        }
    }

    async fn run_node(
        &self,
        node: &TaskNode,
        replanned: bool,
    ) -> std::result::Result<NodeEnd, Stop> {
        self.check_stop()?;
        let complexity = self.checked_complexity(node).await?;
        let mut input = RouteInput {
            kind: node.kind.clone(),
            complexity,
            risk: node.risk,
            irreversible: node.risk == Risk::High,
            kb_pattern: false,
            failed_attempts: 0,
            node: Some(node.id.clone()),
        };
        let (mut rung, mut reason) = self
            .deps
            .router
            .route_with_reason(&input)
            .map_err(Error::from)?;
        (rung, reason) = self.fit_rung(&input, rung, reason)?;
        let mut previous: Option<String> = None;
        for attempt in 1..=MAX_ESCALATIONS + 1 {
            self.check_stop()?;
            let Rung::Model(choice) = rung else {
                return Err(Error::NoModelRung.into());
            };
            let tried = self
                .attempt(
                    node,
                    attempt,
                    choice,
                    reason,
                    complexity,
                    previous.as_deref(),
                )
                .await?;
            if tried.passed {
                return Ok(NodeEnd::Passed);
            }
            if attempt > MAX_ESCALATIONS {
                previous = Some(tried.reason);
                break;
            }
            let replan = self.opts.replan && !replanned && self.wants_replan(node, &tried).await?;
            previous = Some(tried.reason);
            if replan {
                break;
            }
            input.failed_attempts = input.failed_attempts.saturating_add(1);
            match self
                .deps
                .router
                .escalate(&input, rung)
                .map_err(Error::from)?
            {
                Some(next) => {
                    (rung, reason) = self.fit_rung(&input, next, RouteReason::policy())?;
                }
                None => break,
            }
        }
        Ok(NodeEnd::Failed(previous.unwrap_or_default()))
    }

    fn fit_rung(
        &self,
        input: &RouteInput,
        mut rung: Rung,
        mut reason: RouteReason,
    ) -> std::result::Result<(Rung, RouteReason), Stop> {
        let remaining = self.deps.ledger.remaining();
        let mut skipped = false;
        while let Rung::Model(choice) = rung {
            let worst = worst_case_single_call(
                self.deps.pricing.as_deref(),
                &choice,
                attempt_input(self.opts, choice.tier),
                self.opts
                    .max_output_tokens
                    .min(aos_model::MIN_CLAMPED_MAX_TOKENS),
            );
            if worst <= remaining {
                break;
            }
            skipped = true;
            match self
                .deps
                .router
                .escalate(input, rung)
                .map_err(Error::from)?
            {
                Some(next) => rung = next,
                None => {
                    return Err(Stop::Budget("the request spend cap is used up".to_owned()));
                }
            }
        }
        if skipped {
            reason = RouteReason {
                source: RouteSource::Budget,
                expected_cost: MicroUsd(0),
                n: 0,
            };
        }
        Ok((rung, reason))
    }

    async fn attempt(
        &self,
        node: &TaskNode,
        attempt: usize,
        choice: ModelChoice,
        reason: RouteReason,
        complexity: Complexity,
        previous: Option<&str>,
    ) -> std::result::Result<Tried, Stop> {
        let remaining = self.deps.ledger.remaining();
        let cap = attempt_cap(self.opts, self.deps.pricing.as_deref(), &choice, remaining);
        let tag = AttemptTag {
            kind: node.kind.clone(),
            planned_complexity: node.complexity.get(),
            complexity: complexity.get(),
            advisor: choice.advisor,
            budget: cap,
        };
        let rust_gate = self.opts.rust_gate
            && std::path::Path::new(self.workdir)
                .join("Cargo.toml")
                .is_file();
        let gated = rust_gate.then(|| with_rust_gate(node));
        let node = gated.as_ref().unwrap_or(node);
        self.emit(
            Some(node.id.clone()),
            EventKind::NodeRouted {
                choice: Some(choice),
                source: reason.source.as_str().to_owned(),
                expected_cost: if reason.expected_cost == MicroUsd(0) {
                    (self.opts.expected_cost)(&choice)
                } else {
                    reason.expected_cost
                },
                observations: reason.n,
            },
        )
        .await?;
        let plan = Plan {
            cap,
            remaining,
            tag,
            rust_gate,
        };
        if let (Some(runner), Some(lanes)) = (&self.runner, &self.lanes) {
            return self
                .attempt_remote(
                    runner.as_ref(),
                    lanes,
                    node,
                    attempt,
                    choice,
                    previous,
                    plan,
                )
                .await;
        }
        let Some(lanes) = &self.lanes else {
            let slot = Slot {
                sandbox: &self.deps.sandbox,
                root: Path::new(self.workdir),
                place: None,
            };
            return self
                .attempt_in(node, attempt, choice, previous, plan, slot)
                .await;
        };
        let place = lanes.enter(&node.id, attempt).await.map_err(|e| {
            Stop::Failed(format!(
                "cannot prepare a worktree for node {}: {e}",
                node.id
            ))
        })?;
        let slot = Slot {
            sandbox: &place.sandbox,
            root: &place.root,
            place: Some(&place),
        };
        let tried = self
            .attempt_in(node, attempt, choice, previous, plan, slot)
            .await;
        lanes.leave(place).await;
        tried
    }

    async fn attempt_in(
        &self,
        node: &TaskNode,
        attempt: usize,
        choice: ModelChoice,
        previous: Option<&str>,
        plan: Plan,
        slot: Slot<'_>,
    ) -> std::result::Result<Tried, Stop> {
        let Plan {
            cap,
            remaining,
            tag,
            rust_gate,
        } = plan;
        let model = model_id(choice.tier);
        let context = self
            .context_pack(node, model, choice.tier, slot.root)
            .await?;
        let session = SessionId::new(format!("{}-{}-{attempt}", self.opts.request, node.id))
            .map_err(|e| Error::BadId(e.to_string()))?;
        let model_ref = ModelRef::new(self.deps.provider.clone(), model)
            .map_err(|e| Error::BadId(e.to_string()))?;
        let advisor = choice
            .advisor
            .map(|t| ModelRef::new(self.deps.provider.clone(), model_id(t)))
            .transpose()
            .map_err(|e| Error::BadId(e.to_string()))?;
        let caps = CapabilitySet::for_node(node, &self.opts.granted);
        let snapshot = if caps.restricts_writes() {
            match scope_guard::WorkdirSnapshot::take(slot.root).await {
                Ok(s) => Some(s),
                Err(e) => {
                    tracing::info!(
                        node = %node.id,
                        "write scope not checked after the attempt: {e}"
                    );
                    None
                }
            }
        } else {
            None
        };
        let env = AttemptEnv {
            caps: &caps,
            sandbox: slot.sandbox,
            root: slot.root,
            ledger: &self.deps.ledger,
            tools: &[],
        };
        let agent = (self.deps.agents)(&env)
            .map_err(Error::Agent)?
            .with_advisor(advisor)
            .with_cancel(self.cancel.clone())
            .with_capabilities(caps.clone());
        let spec = RunSpec {
            session: session.clone(),
            task: task_text(self.text, node, previous, context.as_ref()),
            model: model_ref,
            effort: Some(choice.effort),
            workdir: slot.root.to_string_lossy().into_owned(),
            max_turns: self.opts.max_turns,
            max_output_tokens: self.opts.max_output_tokens,
        };
        let observer = self.observer;
        let forward = move |e: &Event| observer(Progress::Event(e));
        let scope = slot
            .place
            .is_none()
            .then(|| self.deps.ledger.begin_attempt(cap));
        let run = agent.start(spec, &forward).await;
        let own_cap_hit = cap < remaining && scope.as_ref().is_some_and(|s| s.cap_refused());
        let attempt_spent = scope.as_ref().map_or(MicroUsd(0), |s| s.charged());
        drop(scope);
        let mut result = AttemptResult {
            session,
            model: model.to_owned(),
            effort: Some(choice.effort),
            passed: false,
            cost: MicroUsd(0),
            reason: String::new(),
        };
        let mut budget_stop = None;
        let mut request_stop = false;
        let early = match run {
            Ok(out) => {
                result.cost = out.spend.cost;
                match out.reason {
                    RunEndReason::Cancelled => Some(Stop::Cancelled),
                    RunEndReason::BudgetExceeded if own_cap_hit => {
                        budget_stop = Some(format!(
                            "attempt budget exceeded ({} of {})",
                            usd(attempt_spent),
                            usd(cap)
                        ));
                        None
                    }
                    RunEndReason::BudgetExceeded => {
                        request_stop = true;
                        budget_stop = Some(REQUEST_CAP_STOP.to_owned());
                        None
                    }
                    _ => None,
                }
            }
            Err(e) => {
                result.reason = format!("the agent failed: {e}");
                None
            }
        };
        self.add_cost(result.cost);
        if let Some(snapshot) = &snapshot
            && let Some(why) = snapshot.enforce(&caps).await
        {
            self.emit(
                Some(node.id.clone()),
                EventKind::CapabilityDenied {
                    call_id: "attempt".to_owned(),
                    tool: "scope_check".to_owned(),
                    reason: why.clone(),
                },
            )
            .await?;
            if result.reason.is_empty() {
                result.reason = why;
            } else {
                result.reason = format!("{}; {why}", result.reason);
            }
        }
        if let Some(stop) = early {
            result.reason = match &stop {
                Stop::Cancelled => "cancelled".to_owned(),
                Stop::Budget(r) | Stop::Failed(r) => r.clone(),
            };
            self.record(&node.id, result, &tag, true).await?;
            return Err(stop);
        }
        let mut checks = Vec::new();
        let mut verdict = if result.reason.is_empty() {
            let cancel = self.cancel.clone();
            if rust_gate {
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => {
                        result.reason = "cancelled".to_owned();
                        self.record(&node.id, result, &tag, true).await?;
                        return Err(Stop::Cancelled);
                    }
                    _ = self.deps.verifier.format(node, slot.sandbox) => {}
                }
            }
            let verdict: Verdict = tokio::select! {
                biased;
                () = cancel.cancelled() => {
                    result.reason = "cancelled".to_owned();
                    self.record(&node.id, result, &tag, true).await?;
                    return Err(Stop::Cancelled);
                }
                v = self.deps.verifier.verify(node, slot.sandbox) => v.map_err(Error::from)?,
            };
            for d in &verdict.decisions {
                result.cost = result.cost.saturating_add(d.cost);
                self.add_cost(d.cost);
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
            checks = verdict.checks;
            verdict.passed
        } else {
            false
        };
        if request_stop && !verdict {
            result.reason = after_budget_stop(REQUEST_CAP_STOP, &result.reason);
            self.record(&node.id, result, &tag, true).await?;
            return Err(Stop::Budget(REQUEST_CAP_STOP.to_owned()));
        }
        if verdict && let (Some(lanes), Some(place)) = (&self.lanes, slot.place) {
            match lanes.merge(place).await {
                Ok(files) => {
                    self.emit(Some(node.id.clone()), EventKind::NodeMerged { files })
                        .await?;
                }
                Err(why) => {
                    verdict = false;
                    result.passed = false;
                    result.reason = why;
                }
            }
        }
        if let Some(stop) = &budget_stop {
            result.reason = after_budget_stop(stop, &result.reason);
        }
        self.emit(
            Some(node.id.clone()),
            EventKind::Verified {
                passed: verdict,
                reason: (!result.reason.is_empty()).then(|| result.reason.clone()),
            },
        )
        .await?;
        let reason = result.reason.clone();
        self.record(&node.id, result, &tag, false).await?;
        Ok(Tried {
            passed: verdict,
            reason,
            checks,
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn attempt_remote(
        &self,
        runner: &dyn AttemptRunner,
        lanes: &parallel::Lanes,
        node: &TaskNode,
        attempt: usize,
        choice: ModelChoice,
        previous: Option<&str>,
        plan: Plan,
    ) -> std::result::Result<Tried, Stop> {
        let Plan {
            cap,
            tag,
            rust_gate,
            ..
        } = plan;
        let model = model_id(choice.tier);
        let context = self
            .context_pack(node, model, choice.tier, Path::new(self.workdir))
            .await?;
        let session = SessionId::new(format!("{}-{}-{attempt}", self.opts.request, node.id))
            .map_err(|e| Error::BadId(e.to_string()))?;
        let base = lanes.base().await.map_err(|e| {
            Stop::Failed(format!(
                "cannot snapshot the workdir for node {}: {e}",
                node.id
            ))
        })?;
        let job = AttemptJob {
            key: AttemptKey {
                request: self.opts.request.clone(),
                node: node.id.clone(),
                attempt: u32::try_from(attempt).unwrap_or(u32::MAX),
            },
            session: session.clone(),
            node: node.clone(),
            task: task_text(self.text, node, previous, context.as_ref()),
            provider: self.deps.provider.clone(),
            choice,
            granted: self.opts.granted.clone(),
            base,
            workdir: lanes.repo().to_string_lossy().into_owned(),
            budget: AttemptBudget {
                cap,
                max_turns: self.opts.max_turns,
                max_output_tokens: self.opts.max_output_tokens,
            },
            rust_gate,
            context_budget: self.opts.context_budgets.for_tier(choice.tier),
            mcp_token: None,
        };
        let mut result = AttemptResult {
            session,
            model: model.to_owned(),
            effort: Some(choice.effort),
            passed: false,
            cost: MicroUsd(0),
            reason: String::new(),
        };
        let reservation = match self.deps.ledger.reserve_unmetered(cap) {
            Ok(r) => r,
            Err(e) => {
                let why = format!("the request spend cap cannot hold this attempt: {e}");
                result.reason = why.clone();
                self.record(&node.id, result, &tag, true).await?;
                return Err(Stop::Budget(why));
            }
        };
        let cancel = self.cancel.clone();
        let ran = tokio::select! {
            biased;
            () = cancel.cancelled() => {
                drop(reservation);
                result.reason = "cancelled".to_owned();
                self.record(&node.id, result, &tag, true).await?;
                return Err(Stop::Cancelled);
            }
            r = runner.run(job) => r,
        };
        let report = match ran {
            Ok(r) => r,
            Err(e) => {
                drop(reservation);
                result.reason = format!("the attempt runner failed: {e}");
                return self.remote_end(node, result, &tag, Vec::new()).await;
            }
        };
        reservation.settle(report.cost);
        self.add_cost(report.cost);
        result.session = report.session.clone();
        result.cost = report.cost;
        result.reason = report.reason.clone();
        if let Some(why) = &report.denied {
            self.emit(
                Some(node.id.clone()),
                EventKind::CapabilityDenied {
                    call_id: "attempt".to_owned(),
                    tool: "scope_check".to_owned(),
                    reason: why.clone(),
                },
            )
            .await?;
        }
        for d in &report.decisions {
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
        if report.passed {
            let applied = if report.files.is_empty() {
                Ok(())
            } else {
                lanes.apply(&report.files, &report.patch).await
            };
            match applied {
                Ok(()) => {
                    result.passed = true;
                    self.emit(
                        Some(node.id.clone()),
                        EventKind::NodeMerged {
                            files: report.files.clone(),
                        },
                    )
                    .await?;
                }
                Err(why) => result.reason = why,
            }
        }
        self.remote_end(node, result, &tag, report.checks).await
    }

    async fn remote_end(
        &self,
        node: &TaskNode,
        result: AttemptResult,
        tag: &AttemptTag,
        checks: Vec<CheckResult>,
    ) -> std::result::Result<Tried, Stop> {
        let passed = result.passed;
        let reason = result.reason.clone();
        self.emit(
            Some(node.id.clone()),
            EventKind::Verified {
                passed,
                reason: (!reason.is_empty()).then(|| reason.clone()),
            },
        )
        .await?;
        self.record(&node.id, result, tag, false).await?;
        Ok(Tried {
            passed,
            reason,
            checks,
        })
    }

    async fn context_pack(
        &self,
        node: &TaskNode,
        model: &str,
        tier: Tier,
        root: &Path,
    ) -> Result<Option<ContextPack>> {
        let Some(assembler) = self.deps.context.clone() else {
            return Ok(None);
        };
        let budget = self
            .opts
            .context_budgets
            .for_tier(tier)
            .min(node.budget.max_context_tokens.unwrap_or(u64::MAX));
        let query = ContextQuery {
            node,
            request_text: self.text,
            workdir: root,
            model,
        };
        let (pack, kind) = match assembler.assemble(query, budget).await {
            Ok(pack) => {
                let kind = EventKind::ContextAssembled {
                    items: pack
                        .items
                        .iter()
                        .map(|i| ContextItemRef {
                            source: i.source.clone(),
                            tokens: i.tokens,
                        })
                        .collect(),
                    tokens: pack.tokens,
                    budget,
                    error: None,
                };
                (Some(pack), kind)
            }
            Err(e) => (
                None,
                EventKind::ContextAssembled {
                    items: Vec::new(),
                    tokens: 0,
                    budget,
                    error: Some(e.to_string()),
                },
            ),
        };
        self.emit(Some(node.id.clone()), kind).await?;
        Ok(pack)
    }

    async fn record(
        &self,
        id: &NodeId,
        result: AttemptResult,
        tag: &AttemptTag,
        interrupted: bool,
    ) -> Result<()> {
        self.emit(
            Some(id.clone()),
            EventKind::AttemptRecorded {
                session: result.session.clone(),
                model: result.model.clone(),
                effort: result.effort,
                passed: result.passed,
                cost: result.cost,
                reason: result.reason.clone(),
                kind: tag.kind.clone(),
                planned_complexity: tag.planned_complexity,
                complexity: tag.complexity,
                advisor: tag.advisor,
                interrupted,
                budget: tag.budget,
            },
        )
        .await?;
        let passed = result.passed;
        if let Some(n) = self.out().node_mut(id) {
            n.attempts.push(result);
            n.passed = passed;
        }
        self.publish();
        Ok(())
    }
}

impl LocalKernel {
    pub fn new(deps: KernelDeps) -> Self {
        Self {
            deps,
            decider: None,
            librarian: None,
            worktrees: None,
            runner: None,
        }
    }

    pub fn with_runner(mut self, runner: Arc<dyn AttemptRunner>) -> Self {
        self.runner = Some(runner);
        self
    }

    pub fn with_worktrees(mut self, worktrees: WorktreeDeps) -> Self {
        self.worktrees = Some(worktrees);
        self
    }

    pub fn with_decider(mut self, decider: Arc<dyn Decider>) -> Self {
        self.decider = Some(decider);
        self
    }

    pub fn with_librarian(mut self, librarian: Arc<dyn Librarian>) -> Self {
        self.librarian = Some(librarian);
        self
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
            decider: self.decider.clone(),
            session,
            seq: tokio::sync::Mutex::new(0),
            outcome: Mutex::new(SolveOutcome::new(opts.request.clone())),
            earlier: BTreeSet::new(),
            earlier_passed: BTreeSet::new(),
            librarian: self.librarian.clone(),
            round_start: 0,
            round_kinds: BTreeMap::new(),
            worktrees: self.worktrees.as_ref(),
            cancel: opts.cancel.clone(),
            lanes: None,
            runner: self.runner.clone(),
        };
        run.emit(
            None,
            EventKind::RequestReceived {
                request: opts.request.clone(),
                text: text.to_owned(),
                workdir: workdir.to_owned(),
            },
        )
        .await?;
        run.publish();
        let result = run.drive_all().await;
        run.finish(result).await
    }

    pub async fn follow_up(
        &self,
        text: &str,
        workdir: &str,
        opts: SolveOpts,
        observer: Observer<'_>,
    ) -> Result<SolveOutcome> {
        let session =
            SessionId::new(opts.request.as_str()).map_err(|e| Error::BadId(e.to_string()))?;
        let events = self.deps.log.read(&session, 0).await?;
        let Some(EventKind::RequestReceived { text: original, .. }) =
            events.first().map(|e| &e.kind)
        else {
            return Err(Error::RequestNotFound(opts.request.clone()));
        };
        let Some(last) = events
            .last()
            .filter(|e| matches!(e.kind, EventKind::RunEnded { .. }))
        else {
            return Err(Error::RequestNotEnded(opts.request.clone()));
        };
        let earlier_texts: Vec<String> = events
            .iter()
            .filter_map(|e| match &e.kind {
                EventKind::FollowUpReceived { text } => Some(text.clone()),
                _ => None,
            })
            .collect();
        let mut outcome = outcome_from_events(&opts.request, &events);
        let prior = outcome.cost;
        let plan_text = follow_up_text(original, &earlier_texts, &outcome, text);
        let earlier = outcome.nodes.iter().map(|n| n.id.clone()).collect();
        let earlier_passed = outcome
            .nodes
            .iter()
            .filter(|n| n.passed && !n.replaced)
            .map(|n| n.id.clone())
            .collect();
        outcome.start_round();
        let round_start = outcome.nodes.len();
        let mut run = Run {
            deps: &self.deps,
            opts: &opts,
            text: &plan_text,
            workdir,
            observer,
            decider: self.decider.clone(),
            session,
            seq: tokio::sync::Mutex::new(last.seq + 1),
            outcome: Mutex::new(outcome),
            earlier,
            earlier_passed,
            librarian: self.librarian.clone(),
            round_start,
            round_kinds: BTreeMap::new(),
            worktrees: self.worktrees.as_ref(),
            cancel: opts.cancel.clone(),
            lanes: None,
            runner: self.runner.clone(),
        };
        run.emit(
            None,
            EventKind::FollowUpReceived {
                text: text.to_owned(),
            },
        )
        .await?;
        run.publish();
        let result = match self.deps.ledger.reserve_unmetered(prior) {
            Ok(r) => {
                r.settle(prior);
                run.drive_all().await
            }
            Err(e) => Err(Stop::Budget(format!(
                "the earlier rounds of this request already spent {}: {e}",
                usd(prior)
            ))),
        };
        run.finish(result).await
    }
}
