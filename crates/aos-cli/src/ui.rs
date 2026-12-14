pub mod approvals;
pub mod http;

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aos_core::{BoxFuture, Effort, Event, EventKind, MicroUsd, RunEndReason, SessionId};
use aos_harness::rollback::{RollbackPoint, rollback_points};
use aos_harness::{CancelToken, Checkpointer, RunOutcome};
use aos_model::ModelProvider;
use aos_model::spend::SpendLedger;
use aos_sandbox::{FileChange, GitCheckpoints};
use aos_store::{EventIndex, EventLog, SqliteEventLog};
use serde::{Deserialize, Serialize};

use crate::app::{self, AppError, Deps, RunHooks, RunOpts, SandboxConfig};
use crate::args::SandboxChoice;
use crate::solve::{self, SolveRunOpts};
use aos_kernel::{Progress, SolveOpts, SolveOutcome, SolveStatus, outcome_from_events};
use approvals::{Approvals, PendingApproval};

pub const MODELS: [&str; 3] = ["claude-sonnet-5-5", "claude-opus-5-5", "claude-haiku-5-5"];
const DEFAULT_MAX_TURNS: u32 = 30;
const MAX_OUTPUT_TOKENS: u32 = 16000;

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct ProviderDeps {
    pub provider: Arc<dyn ModelProvider>,
    pub ledger: Arc<SpendLedger>,
}

pub type ProviderFactory = Arc<dyn Fn() -> Result<ProviderDeps, AppError> + Send + Sync>;

#[derive(Debug, thiserror::Error)]
pub enum UiError {
    #[error("{0}")]
    BadRequest(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Conflict(String),
    #[error("{0}")]
    Internal(String),
}

impl UiError {
    pub fn status(&self) -> u16 {
        match self {
            UiError::BadRequest(_) => 400,
            UiError::NotFound(_) => 404,
            UiError::Conflict(_) => 409,
            UiError::Internal(_) => 500,
        }
    }
}

impl From<AppError> for UiError {
    fn from(e: AppError) -> Self {
        match &e {
            AppError::BudgetExhausted { .. } => UiError::Conflict(e.to_string()),
            AppError::Harness(aos_harness::Error::SessionNotFound(_)) => {
                UiError::NotFound(e.to_string())
            }
            _ if e.exit_code() == 2 => UiError::BadRequest(e.to_string()),
            _ => UiError::Internal(e.to_string()),
        }
    }
}

fn internal(e: impl std::fmt::Display) -> UiError {
    UiError::Internal(e.to_string())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunRequest {
    pub task: String,
    pub workdir: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<Effort>,
    #[serde(default)]
    pub max_turns: Option<u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ResumeRequest {
    #[serde(default)]
    pub max_turns: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MessageRequest {
    pub text: String,
    #[serde(default)]
    pub max_turns: Option<u32>,
}

fn context_on() -> bool {
    true
}

fn one() -> usize {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SolveRequest {
    pub text: String,
    pub workdir: String,
    #[serde(default)]
    pub planner_model: Option<String>,
    #[serde(default)]
    pub judge: Option<solve::JudgeChoice>,
    #[serde(default)]
    pub router: Option<solve::RouterChoice>,
    #[serde(default = "context_on")]
    pub context: bool,
    #[serde(default = "context_on")]
    pub librarian: bool,
    #[serde(default)]
    pub allow_mcp: Vec<String>,
    #[serde(default)]
    pub allow_net: Vec<String>,
    #[serde(default = "one")]
    pub parallel: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FollowUpRequest {
    pub text: String,
    #[serde(default)]
    pub planner_model: Option<String>,
    #[serde(default)]
    pub judge: Option<solve::JudgeChoice>,
    #[serde(default)]
    pub router: Option<solve::RouterChoice>,
    #[serde(default = "context_on")]
    pub context: bool,
    #[serde(default = "context_on")]
    pub librarian: bool,
    #[serde(default)]
    pub allow_mcp: Vec<String>,
    #[serde(default)]
    pub allow_net: Vec<String>,
    #[serde(default = "one")]
    pub parallel: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RollbackRequest {
    pub at_seq: u64,
    #[serde(default)]
    pub text: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RollbackResult {
    pub session: String,
    pub changes: Vec<FileChange>,
    pub started: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RollbackPlan {
    pub changes: Vec<FileChange>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiConfig {
    pub models: Vec<String>,
    pub sandbox: String,
    pub network: bool,
    pub db: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSummary {
    pub session: String,
    pub task: String,
    pub model: String,
    pub workdir: String,
    pub started_at_unix_ms: i64,
    pub last_seq: u64,
    pub cost_micro_usd: u64,
    pub state: String,
    pub parent: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RequestSummary {
    pub id: String,
    pub text: String,
    pub status: SolveStatus,
    pub verified: bool,
    pub cost: MicroUsd,
    pub started_at_unix_ms: i64,
}

struct Cached {
    last_seq: u64,
    summary: SessionSummary,
    sort_key: i64,
}

struct Live {
    cancel: CancelToken,
    workdir: PathBuf,
}

type LiveMap = Arc<Mutex<HashMap<String, Live>>>;

struct LiveGuard {
    live: LiveMap,
    session: String,
}

impl Drop for LiveGuard {
    fn drop(&mut self) {
        lock(&self.live).remove(&self.session);
    }
}

struct GitCheckpointer(Arc<GitCheckpoints>);

impl Checkpointer for GitCheckpointer {
    fn snapshot(&self) -> BoxFuture<'_, aos_harness::Result<String>> {
        Box::pin(async move {
            self.0
                .snapshot()
                .await
                .map_err(|e| aos_harness::Error::Checkpoint(e.to_string()))
        })
    }
}

pub struct UiState {
    token: String,
    port: u16,
    db: PathBuf,
    sandbox: SandboxConfig,
    factory: ProviderFactory,
    models: Vec<String>,
    log: Arc<SqliteEventLog>,
    live: LiveMap,
    approvals: Approvals,
    checkpoints: Mutex<HashMap<PathBuf, Arc<GitCheckpoints>>>,
    summaries: Mutex<HashMap<String, Cached>>,
    requests: Arc<Mutex<HashMap<String, SolveOutcome>>>,
    closing: AtomicBool,
}

fn random_token() -> Result<String, AppError> {
    let path = Path::new("/dev/urandom");
    let mut buf = [0u8; 16];
    std::fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut buf))
        .map_err(|e| AppError::Io {
            path: path.to_path_buf(),
            kind: e.kind(),
        })?;
    Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

fn session_id(raw: &str) -> Result<SessionId, UiError> {
    SessionId::new(raw).map_err(|e| UiError::BadRequest(e.to_string()))
}

fn end_state(reason: RunEndReason) -> &'static str {
    match reason {
        RunEndReason::Completed => "completed",
        RunEndReason::TurnLimit => "turn_limit",
        RunEndReason::BudgetExceeded => "budget_exceeded",
        RunEndReason::RateLimited => "rate_limited",
        RunEndReason::ModelStopped => "model_stopped",
        RunEndReason::Cancelled => "cancelled",
        _ => "error",
    }
}

fn summarize(events: &[Event], last_seq: u64) -> Cached {
    let mut summary = SessionSummary {
        session: events
            .first()
            .map(|e| e.session.to_string())
            .unwrap_or_default(),
        task: String::new(),
        model: String::new(),
        workdir: String::new(),
        started_at_unix_ms: events.first().map(|e| e.at_unix_ms).unwrap_or(0),
        last_seq,
        cost_micro_usd: 0,
        state: "interrupted".to_owned(),
        parent: None,
    };
    let mut sort_key = summary.started_at_unix_ms;
    for e in events {
        match &e.kind {
            EventKind::SessionStarted {
                task,
                model,
                workdir,
                ..
            } => {
                summary.task = task.clone();
                summary.model = model.model.clone();
                summary.workdir = workdir.clone();
            }
            EventKind::RequestReceived { text, .. } => {
                summary.task = text.clone();
                summary.model = "solve".to_owned();
            }
            EventKind::ModelResponded { spend, .. } => {
                summary.cost_micro_usd = summary.cost_micro_usd.saturating_add(spend.cost.0);
            }
            EventKind::Forked { parent, .. } => {
                summary.parent = Some(parent.to_string());
                sort_key = e.at_unix_ms;
            }
            _ => {}
        }
    }
    if let Some(EventKind::RunEnded { reason, .. }) = events.last().map(|e| &e.kind) {
        summary.state = end_state(*reason).to_owned();
    }
    Cached {
        last_seq,
        summary,
        sort_key,
    }
}

fn fork_point(events: &[Event], at_seq: u64) -> Result<(RollbackPoint, String), UiError> {
    let Some(point) = rollback_points(events)
        .into_iter()
        .find(|p| p.seq == at_seq)
    else {
        return Err(UiError::BadRequest(format!(
            "seq {at_seq} is not a rollback point (a tool call is pending there or no such event)"
        )));
    };
    let Some(commit) = point.checkpoint.clone() else {
        return Err(UiError::BadRequest(format!(
            "no file checkpoint at or before seq {at_seq}; this log predates checkpoints"
        )));
    };
    Ok((point, commit))
}

fn needs_message(state: &aos_harness::state::SessionState) -> bool {
    state.pending.is_empty()
        && matches!(state.messages.last(), Some(m) if m.role == aos_model::Role::Assistant)
}

impl UiState {
    pub async fn new(
        db: PathBuf,
        sandbox: SandboxConfig,
        factory: ProviderFactory,
        port: u16,
    ) -> Result<Arc<Self>, AppError> {
        let db = if db.is_absolute() {
            db
        } else {
            std::env::current_dir()
                .map_err(|e| AppError::Io {
                    path: db.clone(),
                    kind: e.kind(),
                })?
                .join(db)
        };
        let probe = factory()?;
        let models: Vec<String> = MODELS
            .iter()
            .filter(|m| probe.provider.capabilities(m).is_some())
            .map(|m| (*m).to_owned())
            .collect();
        if models.is_empty() {
            return Err(AppError::InvalidArgument(
                "the provider serves none of the UI models".to_owned(),
            ));
        }
        let log = app::open_log(&db).await?;
        Ok(Arc::new(Self {
            token: random_token()?,
            port,
            db,
            sandbox,
            factory,
            models,
            log,
            live: Arc::default(),
            approvals: Approvals::default(),
            checkpoints: Mutex::default(),
            summaries: Mutex::default(),
            requests: Arc::default(),
            closing: AtomicBool::new(false),
        }))
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn config(&self) -> UiConfig {
        UiConfig {
            models: self.models.clone(),
            sandbox: match self.sandbox.choice {
                SandboxChoice::Bwrap => "bwrap",
                SandboxChoice::None => "none",
            }
            .to_owned(),
            network: self.sandbox.network,
            db: self.db.display().to_string(),
        }
    }

    pub fn approvals(&self) -> Vec<PendingApproval> {
        self.approvals.list()
    }

    pub fn decide(&self, session: &str, call_id: &str, approved: bool) -> Result<(), UiError> {
        if self.approvals.decide(session, call_id, approved) {
            Ok(())
        } else {
            Err(UiError::NotFound("no pending approval".to_owned()))
        }
    }

    pub async fn events(&self, session: &str, from: u64) -> Result<Vec<Event>, UiError> {
        let id = session_id(session)?;
        self.log.read(&id, from).await.map_err(internal)
    }

    pub fn is_live(&self, session: &str) -> bool {
        lock(&self.live).contains_key(session)
    }

    pub fn is_closing(&self) -> bool {
        self.closing.load(Ordering::Relaxed)
    }

    pub async fn open_stream(&self, session: &str) -> Result<(), UiError> {
        let id = session_id(session)?;
        let next = self.log.next_seq(&id).await.map_err(internal)?;
        if next == 0 && !self.is_live(session) {
            return Err(UiError::NotFound(format!("unknown session {session}")));
        }
        Ok(())
    }

    pub async fn session_state(&self, session: &str) -> Result<String, UiError> {
        let id = session_id(session)?;
        let events = self.log.read(&id, 0).await.map_err(internal)?;
        let last = events.last().map(|e| e.seq).unwrap_or(0);
        Ok(summarize(&events, last).summary.state)
    }

    pub async fn sessions(&self) -> Result<Vec<SessionSummary>, UiError> {
        let infos = self.log.sessions().await.map_err(internal)?;
        let mut stale = Vec::new();
        {
            let cache = lock(&self.summaries);
            for info in &infos {
                let key = info.session.to_string();
                if cache.get(&key).is_none_or(|c| c.last_seq != info.last_seq) {
                    stale.push(info.clone());
                }
            }
        }
        for info in stale {
            let events = self.log.read(&info.session, 0).await.map_err(internal)?;
            let last = events.last().map(|e| e.seq).unwrap_or(info.last_seq);
            let cached = summarize(&events, last);
            lock(&self.summaries).insert(info.session.to_string(), cached);
        }
        let live: HashSet<String> = lock(&self.live).keys().cloned().collect();
        let cache = lock(&self.summaries);
        let mut out: Vec<(i64, SessionSummary)> = infos
            .iter()
            .filter_map(|i| cache.get(i.session.as_str()))
            .map(|c| {
                let mut s = c.summary.clone();
                if live.contains(&s.session) {
                    s.state = if self.approvals.has_session(&s.session) {
                        "awaiting_approval"
                    } else {
                        "running"
                    }
                    .to_owned();
                }
                (c.sort_key, s)
            })
            .collect();
        out.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.session.cmp(&b.1.session)));
        Ok(out.into_iter().map(|(_, s)| s).collect())
    }

    fn checkpoints_for(&self, workdir: &Path) -> Result<Arc<GitCheckpoints>, UiError> {
        let mut map = lock(&self.checkpoints);
        if let Some(c) = map.get(workdir) {
            return Ok(c.clone());
        }
        let state_dir = self.db.parent().unwrap_or(Path::new("/"));
        let cp = GitCheckpoints::open(state_dir, workdir)
            .map_err(|e| UiError::BadRequest(format!("checkpoints unavailable: {e}")))?;
        let cp = Arc::new(cp);
        map.insert(workdir.to_path_buf(), cp.clone());
        Ok(cp)
    }

    fn deps(&self, session: &str) -> Result<Deps, UiError> {
        let p = (self.factory)()?;
        Ok(Deps {
            provider: p.provider,
            ledger: p.ledger,
            approver: Arc::new(self.approvals.approver(session)),
        })
    }

    fn hooks(&self, workdir: &Path, cancel: &CancelToken) -> Result<RunHooks, UiError> {
        let cp = self.checkpoints_for(workdir)?;
        Ok(RunHooks {
            cancel: Some(cancel.clone()),
            checkpointer: Some(Arc::new(GitCheckpointer(cp))),
        })
    }

    fn register(
        &self,
        session: &str,
        workdir: PathBuf,
        cancel: CancelToken,
    ) -> Result<LiveGuard, UiError> {
        let mut live = lock(&self.live);
        if live.contains_key(session) {
            return Err(UiError::Conflict(format!("session {session} is running")));
        }
        live.insert(session.to_owned(), Live { cancel, workdir });
        Ok(LiveGuard {
            live: self.live.clone(),
            session: session.to_owned(),
        })
    }

    fn spawn<F>(guard: LiveGuard, run: F)
    where
        F: std::future::Future<Output = aos_harness::Result<RunOutcome>> + Send + 'static,
    {
        tokio::spawn(async move {
            if let Err(e) = run.await {
                eprintln!("aos ui: session {}: {e}", guard.session);
            }
            drop(guard);
        });
    }

    pub async fn start_run(&self, req: RunRequest) -> Result<String, UiError> {
        if req.task.trim().is_empty() {
            return Err(UiError::BadRequest("task is empty".to_owned()));
        }
        let max_turns = req.max_turns.unwrap_or(DEFAULT_MAX_TURNS);
        if max_turns == 0 {
            return Err(UiError::BadRequest("max_turns must be > 0".to_owned()));
        }
        let model = match req.model.filter(|m| !m.is_empty()) {
            Some(m) => m,
            None => self.models.first().cloned().unwrap_or_default(),
        };
        let workdir = app::canonical_workdir(Path::new(&req.workdir))?;
        app::check_db_outside(&self.db, &workdir)?;
        let session = app::new_session_id();
        let cancel = CancelToken::default();
        let hooks = self.hooks(&workdir, &cancel)?;
        let deps = self.deps(&session)?;
        let opts = RunOpts {
            task: req.task,
            workdir: workdir.clone(),
            model,
            effort: req.effort,
            max_turns,
            max_output_tokens: MAX_OUTPUT_TOKENS,
            session: Some(session.clone()),
            sandbox: self.sandbox.choice,
        };
        let (agent, spec) = app::prepare_run(opts, &self.sandbox, &deps, &self.db, hooks).await?;
        let guard = self.register(&session, workdir, cancel)?;
        Self::spawn(
            guard,
            async move { agent.start(spec, &|_: &Event| {}).await },
        );
        Ok(session)
    }

    pub async fn start_solve(&self, req: SolveRequest) -> Result<String, UiError> {
        if req.text.trim().is_empty() {
            return Err(UiError::BadRequest("text is empty".to_owned()));
        }
        let granted = solve::granted(&req.allow_mcp, &req.allow_net)?;
        solve::check_parallel(req.parallel)?;
        let workdir = app::canonical_workdir(Path::new(&req.workdir))?;
        app::check_db_outside(&self.db, &workdir)?;
        let request = solve::new_request_id();
        let cancel = CancelToken::default();
        let hooks = self.hooks(&workdir, &cancel)?;
        let deps = self.deps(&request)?;
        let text = req.text.clone();
        let opts = SolveRunOpts {
            text: req.text,
            workdir: workdir.clone(),
            planner_model: req.planner_model,
            request: Some(request.clone()),
            judge: req
                .judge
                .unwrap_or_else(|| solve::JudgeChoice::auto(|k| std::env::var(k).ok())),
            router: req.router.unwrap_or_default(),
            follow_up: false,
            context: req.context,
            librarian: req.librarian,
            granted,
            parallel: req.parallel,
        };
        let prepared = solve::prepare(opts, &self.sandbox, &deps, &self.db, hooks).await?;
        for note in &prepared.notes {
            eprintln!("aos ui: request {}: {note}", prepared.request);
        }
        let guard = self.register(&request, workdir, cancel.clone())?;
        let initial = SolveOutcome::new(prepared.request.clone());
        self.spawn_solve(prepared, guard, cancel, text, false, initial);
        Ok(request)
    }

    pub async fn follow_up(&self, id: &str, req: FollowUpRequest) -> Result<String, UiError> {
        if req.text.trim().is_empty() {
            return Err(UiError::BadRequest("text is empty".to_owned()));
        }
        let granted = solve::granted(&req.allow_mcp, &req.allow_net)?;
        solve::check_parallel(req.parallel)?;
        let session = session_id(id)?;
        if self.is_live(id) {
            return Err(UiError::Conflict(format!("request {id} is running")));
        }
        let events = self.log.read(&session, 0).await.map_err(internal)?;
        let Some(EventKind::RequestReceived { request, .. }) = events.first().map(|e| &e.kind)
        else {
            return Err(UiError::NotFound(format!("request {id} not found")));
        };
        if !matches!(
            events.last().map(|e| &e.kind),
            Some(EventKind::RunEnded { .. })
        ) {
            return Err(UiError::Conflict(format!(
                "request {id} has not ended: it is running elsewhere or was interrupted"
            )));
        }
        let initial = outcome_from_events(request, &events);
        let workdir = aos_kernel::request_workdir(self.log.as_ref(), request)
            .await
            .map_err(internal)?
            .ok_or_else(|| {
                UiError::BadRequest(format!("request {id} logs no workdir to continue in"))
            })?;
        let workdir = app::canonical_workdir(Path::new(&workdir))?;
        app::check_db_outside(&self.db, &workdir)?;
        let cancel = CancelToken::default();
        let hooks = self.hooks(&workdir, &cancel)?;
        let deps = self.deps(id)?;
        let text = req.text.clone();
        let opts = SolveRunOpts {
            text: req.text,
            workdir: workdir.clone(),
            planner_model: req.planner_model,
            request: Some(id.to_owned()),
            judge: req
                .judge
                .unwrap_or_else(|| solve::JudgeChoice::auto(|k| std::env::var(k).ok())),
            router: req.router.unwrap_or_default(),
            follow_up: true,
            context: req.context,
            librarian: req.librarian,
            granted,
            parallel: req.parallel,
        };
        let prepared = solve::prepare(opts, &self.sandbox, &deps, &self.db, hooks).await?;
        for note in &prepared.notes {
            eprintln!("aos ui: request {}: {note}", prepared.request);
        }
        let guard = self.register(id, workdir, cancel.clone())?;
        self.spawn_solve(prepared, guard, cancel, text, true, initial);
        Ok(id.to_owned())
    }

    fn spawn_solve(
        &self,
        prepared: solve::Prepared,
        guard: LiveGuard,
        cancel: CancelToken,
        text: String,
        follow_up: bool,
        initial: SolveOutcome,
    ) {
        let id = prepared.request.to_string();
        lock(&self.requests).insert(id.clone(), initial);
        let requests = self.requests.clone();
        tokio::spawn(async move {
            let observer = |p: Progress<'_>| {
                if let Progress::Outcome(o) = p {
                    lock(&requests).insert(id.clone(), o.clone());
                }
            };
            let mut opts = SolveOpts::new(prepared.request.clone());
            opts.cancel = cancel;
            opts.granted = prepared.granted.clone();
            opts.parallel = prepared.parallel;
            let result = if follow_up {
                prepared
                    .kernel
                    .follow_up(&text, &prepared.workdir, opts, &observer)
                    .await
            } else {
                prepared
                    .kernel
                    .solve(&text, &prepared.workdir, opts, &observer)
                    .await
            };
            if let Err(e) = result {
                eprintln!("aos ui: request {id}: {e}");
                if let Some(o) = lock(&requests).get_mut(&id) {
                    o.status = SolveStatus::Failed;
                    o.detail = Some(e.to_string());
                }
            }
            drop(guard);
        });
    }

    fn live_outcome(&self, id: &str) -> Option<SolveOutcome> {
        if !lock(&self.live).contains_key(id) {
            return None;
        }
        lock(&self.requests).get(id).cloned()
    }

    async fn stored_request(&self, id: &str) -> Result<(String, SolveOutcome), UiError> {
        let session = session_id(id)?;
        let events = self.log.read(&session, 0).await.map_err(internal)?;
        let not_found = || UiError::NotFound(format!("request {id} not found"));
        let Some(EventKind::RequestReceived { request, text, .. }) =
            events.first().map(|e| &e.kind)
        else {
            return Err(not_found());
        };
        let outcome = outcome_from_events(request, &events);
        Ok((text.clone(), outcome))
    }

    pub async fn request(&self, id: &str) -> Result<SolveOutcome, UiError> {
        if let Some(outcome) = self.live_outcome(id) {
            return Ok(outcome);
        }
        self.stored_request(id).await.map(|(_, outcome)| outcome)
    }

    pub async fn requests(&self) -> Result<Vec<RequestSummary>, UiError> {
        let infos = self.log.request_sessions().await.map_err(internal)?;
        let mut out = Vec::with_capacity(infos.len());
        for info in infos {
            let id = info.session.to_string();
            let (text, stored) = self.stored_request(&id).await?;
            let outcome = self.live_outcome(&id).unwrap_or(stored);
            out.push(RequestSummary {
                id,
                text,
                status: outcome.status,
                verified: outcome.verified,
                cost: outcome.cost,
                started_at_unix_ms: info.started_at_unix_ms,
            });
        }
        Ok(out)
    }

    pub async fn stats(&self) -> Result<crate::stats::StatsReport, UiError> {
        let observations = self.log.routing_observations().await.map_err(internal)?;
        Ok(crate::stats::report(&observations))
    }

    async fn kb_view(&self, workdir: &str) -> Result<crate::kbview::KbView, UiError> {
        let workdir = PathBuf::from(workdir);
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || crate::kbview::KbView::open(&workdir, &db))
            .await
            .map_err(internal)?
            .map_err(UiError::from)
    }

    pub async fn kb_listing(&self, workdir: &str) -> Result<crate::kbview::KbListing, UiError> {
        Ok(self.kb_view(workdir).await?.listing())
    }

    pub async fn kb_search(
        &self,
        workdir: &str,
        query: &str,
        limit: usize,
    ) -> Result<Vec<crate::kbview::KbSearchRow>, UiError> {
        Ok(self.kb_view(workdir).await?.search(query, limit)?)
    }

    pub async fn kb_entry(
        &self,
        workdir: &str,
        id: &str,
    ) -> Result<crate::kbview::KbEntryText, UiError> {
        self.kb_view(workdir)
            .await?
            .entry(id)?
            .ok_or_else(|| UiError::NotFound(format!("unknown kb entry '{id}'")))
    }

    pub fn stop(&self, session: &str) -> Result<(), UiError> {
        match lock(&self.live).get(session) {
            Some(l) => {
                l.cancel.cancel();
                Ok(())
            }
            None => Err(UiError::Conflict(format!(
                "session {session} is not running"
            ))),
        }
    }

    pub async fn resume(&self, session: &str, req: ResumeRequest) -> Result<(), UiError> {
        let max_turns = req.max_turns.unwrap_or(DEFAULT_MAX_TURNS);
        if max_turns == 0 {
            return Err(UiError::BadRequest("max_turns must be > 0".to_owned()));
        }
        session_id(session)?;
        if lock(&self.live).contains_key(session) {
            return Err(UiError::Conflict(format!("session {session} is running")));
        }
        let deps = self.deps(session)?;
        let check = app::resume_check(session, &deps, &self.db).await?;
        if check.state.last_end == Some(RunEndReason::Completed) {
            return Err(UiError::Conflict(format!(
                "session {session} already completed"
            )));
        }
        if needs_message(&check.state) {
            return Err(UiError::Conflict(format!(
                "session {session} waits for a user message"
            )));
        }
        let cancel = CancelToken::default();
        let hooks = self.hooks(&check.workdir, &cancel)?;
        let agent = app::build_loop(&deps, check.log, &check.workdir, &self.sandbox, hooks).await?;
        let guard = self.register(session, check.workdir, cancel)?;
        let id = check.session;
        Self::spawn(guard, async move {
            agent.resume(&id, max_turns, &|_: &Event| {}).await
        });
        Ok(())
    }

    pub async fn message(&self, session: &str, req: MessageRequest) -> Result<(), UiError> {
        let max_turns = req.max_turns.unwrap_or(DEFAULT_MAX_TURNS);
        if max_turns == 0 {
            return Err(UiError::BadRequest("max_turns must be > 0".to_owned()));
        }
        if req.text.trim().is_empty() {
            return Err(UiError::BadRequest("text is empty".to_owned()));
        }
        session_id(session)?;
        if lock(&self.live).contains_key(session) {
            return Err(UiError::Conflict(format!("session {session} is running")));
        }
        let deps = self.deps(session)?;
        let check = app::resume_check(session, &deps, &self.db).await?;
        if !needs_message(&check.state) {
            return Err(UiError::BadRequest(format!(
                "session {session} cannot take a message now: a tool call is pending or the last message is not from the assistant"
            )));
        }
        let cancel = CancelToken::default();
        let hooks = self.hooks(&check.workdir, &cancel)?;
        let agent = app::build_loop(&deps, check.log, &check.workdir, &self.sandbox, hooks).await?;
        let guard = self.register(session, check.workdir, cancel)?;
        let id = check.session;
        let text = req.text;
        Self::spawn(guard, async move {
            agent
                .continue_with(&id, text, max_turns, &|_: &Event| {})
                .await
        });
        Ok(())
    }

    async fn parent_log(&self, session: &str) -> Result<(Vec<Event>, PathBuf), UiError> {
        let parent = session_id(session)?;
        let events = self.log.read(&parent, 0).await.map_err(internal)?;
        let Some(EventKind::SessionStarted { workdir, .. }) = events.first().map(|e| &e.kind)
        else {
            return Err(UiError::NotFound(format!("session {session} not found")));
        };
        let workdir = app::canonical_workdir(Path::new(workdir))?;
        Ok((events, workdir))
    }

    pub async fn rollback_points(&self, session: &str) -> Result<Vec<RollbackPoint>, UiError> {
        let (events, _) = self.parent_log(session).await?;
        Ok(rollback_points(&events))
    }

    pub async fn rollback_plan(&self, session: &str, at_seq: u64) -> Result<RollbackPlan, UiError> {
        let (events, workdir) = self.parent_log(session).await?;
        let (_, commit) = fork_point(&events, at_seq)?;
        let cp = self.checkpoints_for(&workdir)?;
        let changes = cp.plan_restore(&commit).await.map_err(internal)?;
        Ok(RollbackPlan { changes })
    }

    pub async fn rollback(
        &self,
        session: &str,
        req: RollbackRequest,
    ) -> Result<RollbackResult, UiError> {
        let at_seq = req.at_seq;
        let parent = session_id(session)?;
        let (events, workdir) = self.parent_log(session).await?;
        if lock(&self.live).values().any(|l| l.workdir == workdir) {
            return Err(UiError::Conflict(
                "a run on this workdir is live; stop it first".to_owned(),
            ));
        }
        let (point, commit) = fork_point(&events, at_seq)?;
        let text = req.text.filter(|t| !t.trim().is_empty());
        if text.is_some() && !point.needs_message {
            return Err(UiError::BadRequest(format!(
                "seq {at_seq} does not end with an assistant message; roll back without text and resume"
            )));
        }
        let cp = self.checkpoints_for(&workdir)?;
        let outcome = cp.restore(&commit).await.map_err(internal)?;
        let child = session_id(&app::new_session_id())?;
        let mut batch: Vec<Event> = events
            .into_iter()
            .take_while(|e| e.seq <= at_seq)
            .map(|mut e| {
                e.session = child.clone();
                e
            })
            .collect();
        batch.push(Event {
            session: child.clone(),
            seq: at_seq + 1,
            at_unix_ms: now_ms(),
            node: None,
            kind: EventKind::Forked {
                parent,
                at_seq,
                checkpoint: Some(commit),
                undo: Some(outcome.undo),
            },
        });
        self.log.append(batch).await.map_err(internal)?;
        let started = match text {
            Some(text) => {
                self.message(
                    child.as_str(),
                    MessageRequest {
                        text,
                        max_turns: None,
                    },
                )
                .await?;
                true
            }
            None => false,
        };
        Ok(RollbackResult {
            session: child.to_string(),
            changes: outcome.changes,
            started,
        })
    }

    pub async fn shutdown(&self, wait: Duration) {
        self.closing.store(true, Ordering::Relaxed);
        for l in lock(&self.live).values() {
            l.cancel.cancel();
        }
        let deadline = tokio::time::Instant::now() + wait;
        while !lock(&self.live).is_empty() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}
