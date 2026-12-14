use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aos_bus::{Bus, Delivery, decode_json, publish_json};
use aos_core::{
    BoxFuture, CapabilitySet, Event, EventKind, MicroUsd, ModelChoice, ModelRef, NodeId,
    ProviderId, RequestId, RunEndReason, SessionId, TaskNode,
};
use aos_harness::{CancelToken, RunOutcome, RunSpec};
use aos_model::{Decision, SpendLedger, SpendLimit};
use aos_router::model_id;
use aos_sandbox::{SandboxId, SandboxSpec};
use aos_store::EventLog;
use aos_tools::Tool;
use aos_verify::{CheckResult, Verifier};
use futures_util::FutureExt;
use serde::{Deserialize, Serialize};

use crate::scope_guard::WorkdirSnapshot;
use crate::{
    AgentFactory, AttemptEnv, Error, Result, WorktreeDeps, after_budget_stop, now_ms, parallel, usd,
};

pub const ATTEMPTS_SUBJECT: &str = "aos.attempts";

pub const WORKER_LOST: &str = "worker lost";

pub const RESULTS_PREFIX: &str = "aos.results";

pub const NO_GATEWAY: &str = "this job carries an MCP session token but the worker has no MCP gateway; start the worker with --gateway URL";

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionToken(String);

impl SessionToken {
    pub fn new(token: impl Into<String>) -> Self {
        Self(token.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for SessionToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SessionToken([redacted])")
    }
}

pub type TokenIssuer =
    Arc<dyn Fn(&AttemptJob) -> std::result::Result<Option<SessionToken>, String> + Send + Sync>;

pub type RemoteTools = Arc<
    dyn Fn(SessionToken) -> BoxFuture<'static, std::result::Result<Vec<Arc<dyn Tool>>, String>>
        + Send
        + Sync,
>;

pub fn results_subject(request: &RequestId) -> String {
    Subjects::default().results_for(request)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subjects {
    pub attempts: String,
    pub results: String,
}

impl Default for Subjects {
    fn default() -> Self {
        Self {
            attempts: ATTEMPTS_SUBJECT.to_owned(),
            results: RESULTS_PREFIX.to_owned(),
        }
    }
}

impl Subjects {
    pub fn under(prefix: &str) -> Self {
        Self {
            attempts: format!("{prefix}.attempts"),
            results: format!("{prefix}.results"),
        }
    }

    pub fn results_for(&self, request: &RequestId) -> String {
        format!("{}.{request}", self.results)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttemptKey {
    pub request: RequestId,
    pub node: NodeId,
    pub attempt: u32,
}

impl AttemptKey {
    pub fn id(&self) -> String {
        format!("{}:{}:{}", self.request, self.node, self.attempt)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttemptBudget {
    pub cap: MicroUsd,
    pub max_turns: u32,
    pub max_output_tokens: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttemptJob {
    pub key: AttemptKey,
    pub session: SessionId,
    pub node: TaskNode,
    pub task: String,
    pub provider: ProviderId,
    pub choice: ModelChoice,
    #[serde(default)]
    pub granted: CapabilitySet,
    pub base: String,
    pub workdir: String,
    pub budget: AttemptBudget,
    #[serde(default)]
    pub rust_gate: bool,
    #[serde(default)]
    pub context_budget: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp_token: Option<SessionToken>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttemptReport {
    pub key: AttemptKey,
    pub session: SessionId,
    pub passed: bool,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub cost: MicroUsd,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default, with = "hex")]
    pub patch: Vec<u8>,
    #[serde(default)]
    pub decisions: Vec<Decision>,
    #[serde(default)]
    pub checks: Vec<CheckResult>,
    #[serde(default)]
    pub denied: Option<String>,
    #[serde(default)]
    pub worker: String,
}

impl AttemptReport {
    fn failed(job: &AttemptJob, worker: &str, reason: String) -> Self {
        Self {
            key: job.key.clone(),
            session: job.session.clone(),
            passed: false,
            reason,
            cost: MicroUsd(0),
            files: Vec::new(),
            patch: Vec::new(),
            decisions: Vec::new(),
            checks: Vec::new(),
            denied: None,
            worker: worker.to_owned(),
        }
    }
}

mod hex {
    use serde::{Deserialize, Deserializer, Serializer};

    const DIGITS: &[u8; 16] = b"0123456789abcdef";

    pub fn serialize<S: Serializer>(bytes: &[u8], s: S) -> std::result::Result<S::Ok, S::Error> {
        let mut out = String::with_capacity(bytes.len() * 2);
        for b in bytes {
            out.push(char::from(DIGITS[usize::from(b >> 4)]));
            out.push(char::from(DIGITS[usize::from(b & 0x0f)]));
        }
        s.serialize_str(&out)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<Vec<u8>, D::Error> {
        let text = String::deserialize(d)?;
        if text.len() % 2 != 0 {
            return Err(serde::de::Error::custom("odd hex length"));
        }
        (0..text.len())
            .step_by(2)
            .map(|i| {
                text.get(i..i + 2)
                    .and_then(|h| u8::from_str_radix(h, 16).ok())
                    .ok_or_else(|| serde::de::Error::custom("bad hex digit"))
            })
            .collect()
    }
}

pub trait AttemptRunner: Send + Sync {
    fn run(&self, job: AttemptJob) -> BoxFuture<'_, Result<AttemptReport>>;
    fn finish<'a>(&'a self, _request: &'a RequestId) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }
}

fn bad_id(e: impl std::fmt::Display) -> Error {
    Error::BadId(e.to_string())
}

pub fn wake_session(session: &SessionId, delivery: u32) -> Result<SessionId> {
    SessionId::new(format!("{session}-w{delivery}")).map_err(bad_id)
}

fn candidate_sessions(session: &SessionId, delivery: u32) -> Result<Vec<SessionId>> {
    let mut out = vec![session.clone()];
    for d in 2..delivery {
        out.push(wake_session(session, d)?);
    }
    Ok(out)
}

enum Start {
    Fresh(SessionId),
    Resume(SessionId),
}

impl Start {
    fn session(&self) -> &SessionId {
        match self {
            Start::Fresh(s) | Start::Resume(s) => s,
        }
    }
}

#[derive(Clone)]
pub struct LocalRunner {
    log: Arc<dyn EventLog>,
    verifier: Arc<dyn Verifier>,
    agents: AgentFactory,
    worktrees: WorktreeDeps,
    ledger: Arc<SpendLedger>,
    name: String,
    remote: Option<RemoteTools>,
}

impl LocalRunner {
    pub fn new(
        log: Arc<dyn EventLog>,
        verifier: Arc<dyn Verifier>,
        agents: AgentFactory,
        worktrees: WorktreeDeps,
        ledger: Arc<SpendLedger>,
    ) -> Self {
        Self {
            log,
            verifier,
            agents,
            worktrees,
            ledger,
            name: "local".to_owned(),
            remote: None,
        }
    }

    pub fn with_remote_tools(mut self, remote: RemoteTools) -> Self {
        self.remote = Some(remote);
        self
    }

    pub fn named(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn worktree_path(&self, key: &AttemptKey) -> PathBuf {
        self.worktrees
            .dir
            .join(key.request.as_str())
            .join(format!("{}-{}", key.node, key.attempt))
    }

    pub async fn stored(&self, job: &AttemptJob, delivery: u32) -> Result<Option<AttemptReport>> {
        let id = job.key.id();
        for session in candidate_sessions(&job.session, delivery)? {
            for e in self.log.read(&session, 0).await?.iter().rev() {
                if let EventKind::AttemptReported { key, report } = &e.kind
                    && key == &id
                    && let Ok(r) = serde_json::from_value::<AttemptReport>(report.clone())
                {
                    return Ok(Some(r));
                }
            }
        }
        Ok(None)
    }

    pub async fn run_delivery(&self, job: AttemptJob, delivery: u32) -> Result<AttemptReport> {
        if let Some(r) = self.stored(&job, delivery).await? {
            return Ok(r);
        }
        let repo = std::fs::canonicalize(&job.workdir)
            .map_err(|e| Error::Runner(format!("workdir {}: {e}", job.workdir)))?;
        let path = self.worktree_path(&job.key);
        let mut prior = None;
        for s in candidate_sessions(&job.session, delivery)? {
            if self.log.next_seq(&s).await? > 0 {
                prior = Some(s);
            }
        }
        let start = match prior {
            None => Start::Fresh(job.session.clone()),
            Some(s) => {
                let same_base =
                    path.is_dir() && parallel::head(&path).await.as_deref() == Some(&job.base);
                if same_base {
                    Start::Resume(s)
                } else {
                    abandon(self.log.as_ref(), &s).await;
                    Start::Fresh(wake_session(&job.session, delivery.max(2))?)
                }
            }
        };
        let report = self.attempt(&job, start, &repo, &path).await?;
        self.store(&report).await;
        Ok(report)
    }

    async fn store(&self, report: &AttemptReport) {
        let value = match serde_json::to_value(report) {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!("cannot encode the attempt report: {e}");
                return;
            }
        };
        let stored = async {
            let seq = self.log.next_seq(&report.session).await?;
            self.log
                .append(vec![Event {
                    session: report.session.clone(),
                    seq,
                    at_unix_ms: now_ms(),
                    node: None,
                    kind: EventKind::AttemptReported {
                        key: report.key.id(),
                        report: value,
                    },
                }])
                .await
        }
        .await;
        if let Err(e) = stored {
            tracing::warn!(session = %report.session, "cannot store the attempt report: {e}");
        }
    }

    async fn attempt(
        &self,
        job: &AttemptJob,
        start: Start,
        repo: &Path,
        path: &Path,
    ) -> Result<AttemptReport> {
        let resumed = matches!(start, Start::Resume(_));
        let spec = if resumed {
            SandboxSpec {
                repo: path.to_path_buf(),
                base_rev: None,
                worktree: None,
                ..self.worktrees.spec.clone()
            }
        } else {
            SandboxSpec {
                repo: repo.to_path_buf(),
                base_rev: Some(job.base.clone()),
                worktree: Some(path.to_path_buf()),
                ..self.worktrees.spec.clone()
            }
        };
        let sandbox = self
            .worktrees
            .sandbox
            .create(spec)
            .await
            .map_err(|e| Error::Runner(format!("cannot prepare the worktree: {e}")))?;
        let root = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let report = self.attempt_in(job, &start, &sandbox, &root).await;
        if let Err(e) = self.worktrees.sandbox.destroy(&sandbox).await {
            tracing::info!("cannot remove the worktree {}: {e}", root.display());
        }
        if resumed && let Err(e) = aos_sandbox::remove_worktree(repo, &root).await {
            tracing::info!("cannot remove the worktree {}: {e}", root.display());
        }
        report
    }

    async fn attempt_in(
        &self,
        job: &AttemptJob,
        start: &Start,
        sandbox: &SandboxId,
        root: &Path,
    ) -> Result<AttemptReport> {
        let session = start.session().clone();
        let mut report = AttemptReport::failed(job, &self.name, String::new());
        report.session = session.clone();
        let ledger = Arc::new(SpendLedger::new(SpendLimit {
            cap: job.budget.cap.min(self.ledger.remaining()),
            max_requests_per_minute: self.ledger.limit().max_requests_per_minute,
        }));
        let mut earlier = None;
        if let Start::Resume(s) = start {
            let events = self.log.read(s, 0).await?;
            let state = aos_harness::state::project(&events)
                .map_err(|e| Error::Runner(format!("cannot resume {s}: {e}")))?;
            match ledger.reserve_unmetered(state.spend.cost) {
                Ok(r) => r.settle(state.spend.cost),
                Err(_) => {
                    report.cost = state.spend.cost;
                    report.reason = format!(
                        "attempt budget exceeded ({} of {})",
                        usd(state.spend.cost),
                        usd(job.budget.cap)
                    );
                    return Ok(report);
                }
            }
            earlier = Some(state);
        }
        let remote = match (&job.mcp_token, &self.remote) {
            (None, _) => Vec::new(),
            (Some(_), None) => {
                report.reason = NO_GATEWAY.to_owned();
                return Ok(report);
            }
            (Some(token), Some(fetch)) => match fetch(token.clone()).await {
                Ok(tools) => tools,
                Err(e) => {
                    report.reason = format!("cannot load the MCP tools from the gateway: {e}");
                    return Ok(report);
                }
            },
        };
        let caps = CapabilitySet::for_node(&job.node, &job.granted);
        let snapshot = caps
            .restricts_writes()
            .then(|| WorkdirSnapshot::clean(root));
        let env = AttemptEnv {
            caps: &caps,
            sandbox,
            root,
            ledger: &ledger,
            tools: &remote,
        };
        let advisor = job
            .choice
            .advisor
            .map(|t| ModelRef::new(job.provider.clone(), model_id(t)))
            .transpose()
            .map_err(bad_id)?;
        let model =
            ModelRef::new(job.provider.clone(), model_id(job.choice.tier)).map_err(bad_id)?;
        let agent = (self.agents)(&env)
            .map_err(Error::Agent)?
            .with_advisor(advisor)
            .with_capabilities(caps.clone());
        let quiet = |_: &Event| {};
        let run = match (start, earlier) {
            (Start::Resume(s), Some(state)) if state.last_end == Some(RunEndReason::Completed) => {
                Ok(RunOutcome {
                    session: s.clone(),
                    reason: RunEndReason::Completed,
                    turns: state.turns,
                    spend: state.spend,
                    final_text: None,
                })
            }
            (Start::Resume(s), _) => agent.resume(s, job.budget.max_turns, &quiet).await,
            (Start::Fresh(s), _) => {
                let spec = RunSpec {
                    session: s.clone(),
                    task: job.task.clone(),
                    model,
                    effort: Some(job.choice.effort),
                    workdir: root.to_string_lossy().into_owned(),
                    max_turns: job.budget.max_turns,
                    max_output_tokens: job.budget.max_output_tokens,
                };
                agent.start(spec, &quiet).await
            }
        };
        let mut budget_stop = None;
        match run {
            Ok(out) => {
                report.cost = out.spend.cost;
                match out.reason {
                    RunEndReason::BudgetExceeded => {
                        budget_stop = Some(format!(
                            "attempt budget exceeded ({} of {})",
                            usd(ledger.charged()),
                            usd(ledger.limit().cap)
                        ));
                    }
                    RunEndReason::Cancelled => report.reason = "cancelled".to_owned(),
                    _ => {}
                }
            }
            Err(e) => report.reason = format!("the agent failed: {e}"),
        }
        if let Some(snapshot) = &snapshot
            && let Some(why) = snapshot.enforce(&caps).await
        {
            report.denied = Some(why.clone());
            report.reason = if report.reason.is_empty() {
                why
            } else {
                format!("{}; {why}", report.reason)
            };
        }
        if !report.reason.is_empty() {
            if let Some(stop) = &budget_stop {
                report.reason = after_budget_stop(stop, &report.reason);
            }
            return Ok(report);
        }
        if job.rust_gate {
            let _ = self.verifier.format(&job.node, sandbox).await;
        }
        match self.verifier.verify(&job.node, sandbox).await {
            Ok(verdict) => {
                for d in &verdict.decisions {
                    report.cost = report.cost.saturating_add(d.cost);
                }
                report.passed = verdict.passed;
                report.reason = verdict.reason;
                report.checks = verdict.checks;
                report.decisions = verdict.decisions;
            }
            Err(e) => {
                report.reason = format!("verify failed: {e}");
                return Ok(report);
            }
        }
        if report.passed {
            match parallel::diff_against(root, &job.base).await {
                Ok((files, patch)) => {
                    report.files = files;
                    report.patch = patch;
                }
                Err(e) => {
                    report.passed = false;
                    report.reason = format!("cannot compute the patch: {e}");
                }
            }
        }
        if let Some(stop) = &budget_stop {
            report.reason = after_budget_stop(stop, &report.reason);
        }
        Ok(report)
    }
}

async fn abandon(log: &dyn EventLog, session: &SessionId) {
    let appended = async {
        let seq = log.next_seq(session).await?;
        log.append(vec![Event {
            session: session.clone(),
            seq,
            at_unix_ms: now_ms(),
            node: None,
            kind: EventKind::RunEnded {
                reason: RunEndReason::Error,
                detail: Some(WORKER_LOST.to_owned()),
            },
        }])
        .await
    }
    .await;
    if let Err(e) = appended {
        tracing::info!(%session, "cannot mark the lost attempt session: {e}");
    }
}

impl AttemptRunner for LocalRunner {
    fn run(&self, job: AttemptJob) -> BoxFuture<'_, Result<AttemptReport>> {
        Box::pin(self.run_delivery(job, 1))
    }
}

pub struct BusRunner {
    bus: Arc<dyn Bus>,
    tokens: Option<TokenIssuer>,
    poll: Duration,
    lease: Duration,
    wait: Option<Duration>,
    subjects: Subjects,
    inbox: Mutex<HashMap<String, AttemptReport>>,
    pulling: tokio::sync::Mutex<()>,
}

impl BusRunner {
    pub fn new(bus: Arc<dyn Bus>) -> Self {
        Self {
            bus,
            tokens: None,
            poll: Duration::from_millis(100),
            lease: Duration::from_secs(30),
            wait: None,
            subjects: Subjects::default(),
            inbox: Mutex::new(HashMap::new()),
            pulling: tokio::sync::Mutex::new(()),
        }
    }

    pub fn with_poll(mut self, poll: Duration) -> Self {
        self.poll = poll;
        self
    }

    pub fn with_wait(mut self, wait: Option<Duration>) -> Self {
        self.wait = wait;
        self
    }

    pub fn with_lease(mut self, lease: Duration) -> Self {
        self.lease = lease;
        self
    }

    pub fn with_subjects(mut self, subjects: Subjects) -> Self {
        self.subjects = subjects;
        self
    }

    pub fn with_tokens(mut self, tokens: TokenIssuer) -> Self {
        self.tokens = Some(tokens);
        self
    }

    fn take(&self, id: &str) -> Option<AttemptReport> {
        self.inbox
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(id)
    }

    async fn drain(&self, subject: &str) -> Result<()> {
        let _pulling = self.pulling.lock().await;
        for d in self.bus.pull(subject, 32, self.lease).await? {
            match decode_json::<AttemptReport>(&d.message) {
                Ok(r) => {
                    self.inbox
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .insert(r.key.id(), r);
                }
                Err(e) => tracing::warn!("dropping an undecodable attempt result: {e}"),
            }
            if let Err(e) = self.bus.ack(&d.delivery_id).await {
                tracing::info!("cannot ack an attempt result: {e}");
            }
        }
        Ok(())
    }
}

impl AttemptRunner for BusRunner {
    fn run(&self, mut job: AttemptJob) -> BoxFuture<'_, Result<AttemptReport>> {
        Box::pin(async move {
            if let Some(issue) = &self.tokens {
                job.mcp_token = issue(&job).map_err(|e| {
                    Error::Runner(format!("cannot issue the MCP session token: {e}"))
                })?;
            }
            let id = job.key.id();
            let subject = self.subjects.results_for(&job.key.request);
            publish_json(self.bus.as_ref(), &id, &self.subjects.attempts, &job).await?;
            let deadline = self.wait.map(|w| tokio::time::Instant::now() + w);
            loop {
                if let Some(r) = self.take(&id) {
                    return Ok(r);
                }
                self.drain(&subject).await?;
                if let Some(r) = self.take(&id) {
                    return Ok(r);
                }
                if deadline.is_some_and(|d| tokio::time::Instant::now() >= d) {
                    return Err(Error::Runner(format!(
                        "no result for attempt {id} before the deadline"
                    )));
                }
                tokio::time::sleep(self.poll).await;
            }
        })
    }

    fn finish<'a>(&'a self, request: &'a RequestId) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let subject = self.subjects.results_for(request);
            if let Err(e) = self.bus.retire(&subject).await {
                tracing::info!("cannot retire {subject}: {e}");
            }
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerConfig {
    pub lease: Duration,
    pub poll: Duration,
    pub concurrency: usize,
    pub subjects: Subjects,
}

impl Default for WorkerConfig {
    fn default() -> Self {
        Self {
            lease: Duration::from_secs(60),
            poll: Duration::from_millis(500),
            concurrency: 1,
            subjects: Subjects::default(),
        }
    }
}

pub struct Worker {
    bus: Arc<dyn Bus>,
    runner: Arc<LocalRunner>,
    cfg: WorkerConfig,
}

impl Worker {
    pub fn new(bus: Arc<dyn Bus>, runner: LocalRunner, cfg: WorkerConfig) -> Self {
        Self {
            bus,
            runner: Arc::new(runner),
            cfg,
        }
    }

    pub async fn run(&self, stop: CancelToken) {
        let lanes = (0..self.cfg.concurrency.max(1)).map(|_| self.lane(&stop));
        futures_util::future::join_all(lanes).await;
    }

    async fn lane(&self, stop: &CancelToken) {
        while !stop.is_cancelled() {
            let handled = match self.step().await {
                Ok(h) => h,
                Err(e) => {
                    tracing::warn!(worker = %self.runner.name, "worker step failed: {e}");
                    false
                }
            };
            if !handled {
                tokio::select! {
                    () = stop.cancelled() => return,
                    () = tokio::time::sleep(self.cfg.poll) => {}
                }
            }
        }
    }

    pub async fn step(&self) -> Result<bool> {
        let Some(d) = self
            .bus
            .pull(&self.cfg.subjects.attempts, 1, self.cfg.lease)
            .await?
            .into_iter()
            .next()
        else {
            return Ok(false);
        };
        self.handle(d).await?;
        Ok(true)
    }

    async fn handle(&self, d: Delivery) -> Result<()> {
        let job: AttemptJob = match decode_json(&d.message) {
            Ok(j) => j,
            Err(e) => {
                tracing::warn!("dropping an undecodable attempt job: {e}");
                self.bus.ack(&d.delivery_id).await?;
                return Ok(());
            }
        };
        let name = self.runner.name.clone();
        let work = std::panic::AssertUnwindSafe(self.runner.run_delivery(job.clone(), d.attempt))
            .catch_unwind();
        let beat = (self.cfg.lease / 3).max(Duration::from_millis(1));
        let heartbeat = async {
            loop {
                tokio::time::sleep(beat).await;
                if let Err(e) = self.bus.extend(&d.delivery_id).await {
                    tracing::info!(worker = %name, "cannot extend the attempt lease: {e}");
                }
            }
        };
        let finished = tokio::select! {
            r = work => r,
            () = heartbeat => return Err(Error::Runner("the heartbeat stopped".to_owned())),
        };
        let report = match finished {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => AttemptReport::failed(&job, &name, format!("the worker failed: {e}")),
            Err(_) => AttemptReport::failed(
                &job,
                &name,
                "the worker panicked during the attempt".to_owned(),
            ),
        };
        publish_json(
            self.bus.as_ref(),
            &format!("{}:result", job.key.id()),
            &self.cfg.subjects.results_for(&job.key.request),
            &report,
        )
        .await?;
        if let Err(e) = self.bus.ack(&d.delivery_id).await {
            tracing::info!(worker = %name, "cannot ack the attempt job: {e}");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_round_trips_a_binary_patch_and_tolerates_missing_fields() {
        let key = AttemptKey {
            request: RequestId::new("req-1").unwrap(),
            node: NodeId::new("a").unwrap(),
            attempt: 2,
        };
        assert_eq!(key.id(), "req-1:a:2");
        let report = AttemptReport {
            key: key.clone(),
            session: SessionId::new("req-1-a-2").unwrap(),
            passed: true,
            reason: String::new(),
            cost: MicroUsd(7),
            files: vec!["a.bin".into()],
            patch: vec![0, 1, 0xfe, 0xff, b'\n'],
            decisions: Vec::new(),
            checks: Vec::new(),
            denied: None,
            worker: "w1".into(),
        };
        let value = serde_json::to_value(&report).unwrap();
        assert_eq!(value["patch"], "0001feff0a");
        let back: AttemptReport = serde_json::from_value(value).unwrap();
        assert_eq!(back, report);
        let minimal: AttemptReport = serde_json::from_value(serde_json::json!({
            "key": key, "session": "req-1-a-2", "passed": false, "extra": 1
        }))
        .unwrap();
        assert!(minimal.patch.is_empty());
        assert!(
            serde_json::from_value::<AttemptReport>(serde_json::json!({
                "key": key, "session": "s", "passed": false, "patch": "abc"
            }))
            .is_err()
        );
    }

    #[test]
    fn a_job_skips_a_missing_token_and_never_debug_prints_one() {
        let job: AttemptJob = serde_json::from_value(serde_json::json!({
            "key": {"request": "req-1", "node": "a", "attempt": 1},
            "session": "req-1-a-1",
            "node": {
                "id": "a", "title": "t", "kind": "code", "goal": "g", "acceptance": [],
                "scope": {"read": [], "write": []}, "deps": [], "complexity": 1,
                "risk": "low", "verify": [], "kb_refs": [], "budget": {
                    "max_cost": null, "max_context_tokens": null, "max_output_tokens": null,
                    "max_attempts": null, "max_wall_secs": null
                }
            },
            "task": "do it",
            "provider": "fake",
            "choice": {"tier": "haiku", "effort": "low"},
            "base": "abc",
            "workdir": "/w",
            "budget": {"cap": 1, "max_turns": 1, "max_output_tokens": 1}
        }))
        .unwrap();
        assert_eq!(job.mcp_token, None);
        let value = serde_json::to_value(&job).unwrap();
        assert!(value.get("mcp_token").is_none());
        let mut with = job.clone();
        with.mcp_token = Some(SessionToken::new("fake-session-token"));
        let value = serde_json::to_value(&with).unwrap();
        assert_eq!(value["mcp_token"], "fake-session-token");
        let back: AttemptJob = serde_json::from_value(value).unwrap();
        assert_eq!(back, with);
        assert!(!format!("{with:?}").contains("fake-session-token"));
    }

    #[test]
    fn wake_sessions_are_numbered_by_delivery() {
        let s = SessionId::new("req-1-a-1").unwrap();
        assert_eq!(wake_session(&s, 3).unwrap().as_str(), "req-1-a-1-w3");
        let all = candidate_sessions(&s, 4).unwrap();
        let names: Vec<&str> = all.iter().map(SessionId::as_str).collect();
        assert_eq!(names, ["req-1-a-1", "req-1-a-1-w2", "req-1-a-1-w3"]);
    }
}
