use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use aos_core::{Effort, Event, MicroUsd, ModelRef, RunEndReason, SessionId};
use aos_harness::approval::Approver;
use aos_harness::state::SessionState;
use aos_harness::{AgentLoop, CancelToken, Checkpointer, RunOutcome, RunSpec};
use aos_model::ModelProvider;
use aos_model::spend::{SpendError, SpendLedger};
use aos_sandbox::{Confinement, LocalSandbox, Sandbox, SandboxSpec};
use aos_store::{EventLog, SqliteEventLog};
use aos_tools::bash::Bash;
use aos_tools::fs::{EditFile, ReadFile, WriteFile};
use aos_tools::search::{ListFiles, Search};
use aos_tools::{ReadTracker, ToolContext, ToolSet};

use crate::args::SandboxChoice;
use crate::render::{format_usd, render_event, render_outcome};

/// Invariant: `exit_code` is 2 for configuration errors and 1 otherwise (unchecked).
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum AppError {
    #[error("workdir {0} is not a directory")]
    BadWorkdir(PathBuf),
    #[error("event db {db} is inside the workdir {workdir}; choose a path outside it")]
    DbInsideWorkdir { db: PathBuf, workdir: PathBuf },
    #[error("model {0} is not served by the provider")]
    UnknownModel(String),
    #[error(
        "bubblewrap unavailable: {0}; rerun with --sandbox none (every bash call will then need approval)"
    )]
    SandboxUnavailable(String),
    #[error("cannot determine the state directory: set XDG_STATE_HOME or HOME or pass --db")]
    NoStateDir,
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    #[error("io error on {path}: {kind}")]
    Io {
        path: PathBuf,
        kind: std::io::ErrorKind,
    },
    #[error(transparent)]
    Harness(#[from] aos_harness::Error),
    #[error(transparent)]
    Store(#[from] aos_store::Error),
    #[error(transparent)]
    Sandbox(#[from] aos_sandbox::Error),
    #[error(transparent)]
    Tools(#[from] aos_tools::Error),
    #[error(transparent)]
    Spend(#[from] SpendError),
    #[error("budget exhausted: session already spent {spent} of {cap}")]
    BudgetExhausted { spent: String, cap: String },
}

impl AppError {
    pub fn exit_code(&self) -> i32 {
        match self {
            AppError::BadWorkdir(_)
            | AppError::DbInsideWorkdir { .. }
            | AppError::UnknownModel(_)
            | AppError::SandboxUnavailable(_)
            | AppError::NoStateDir
            | AppError::InvalidArgument(_)
            | AppError::Spend(_) => 2,
            AppError::BudgetExhausted { .. } => 3,
            _ => 1,
        }
    }
}

/// Invariant: `ledger` is the same `Arc` the provider was built with, one per process run (ADR-0011) (unchecked).
pub struct Deps {
    pub provider: Arc<dyn ModelProvider>,
    pub ledger: Arc<SpendLedger>,
    pub approver: Arc<dyn Approver>,
}

#[derive(Clone, Default)]
pub struct RunHooks {
    pub cancel: Option<CancelToken>,
    pub checkpointer: Option<Arc<dyn Checkpointer>>,
}

/// `workdir` is stored as given; `run_task_with` canonicalizes it (unchecked).
#[derive(Debug, Clone)]
pub struct RunOpts {
    pub task: String,
    pub workdir: PathBuf,
    pub model: String,
    pub effort: Option<Effort>,
    pub max_turns: u32,
    pub max_output_tokens: u32,
    pub session: Option<String>,
    pub sandbox: SandboxChoice,
}

/// `ro_paths` apply only under `SandboxChoice::Bwrap`; `network` defaults to off (unchecked).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxConfig {
    pub choice: SandboxChoice,
    pub ro_paths: Vec<PathBuf>,
    pub network: bool,
}

impl SandboxConfig {
    pub fn new(choice: SandboxChoice) -> Self {
        Self {
            choice,
            ro_paths: Vec::new(),
            network: false,
        }
    }
}

/// True only for `Bwrap` with network off (test: src/app.rs::tests::bash_confined_only_with_bwrap_and_no_network).
/// The flag given to `Bash`: only then is bash Reversible and runs without approval (unchecked).
pub fn bash_is_confined(choice: SandboxChoice, network: bool) -> bool {
    choice == SandboxChoice::Bwrap && !network
}

/// Exit codes: 0 completed, 3 budget, 4 turn limit, 5 rate limited, 6 model stopped, 130 cancelled, 1 otherwise (test: src/app.rs::tests::exit_codes_map_reasons).
pub fn exit_code(reason: RunEndReason) -> i32 {
    match reason {
        RunEndReason::Completed => 0,
        RunEndReason::BudgetExceeded => 3,
        RunEndReason::TurnLimit => 4,
        RunEndReason::RateLimited => 5,
        RunEndReason::ModelStopped => 6,
        RunEndReason::Cancelled => 130,
        _ => 1,
    }
}

/// `$XDG_STATE_HOME/aos/events.db` first, else `$HOME/.local/state/aos/events.db` (test: src/app.rs::tests::default_db_path_prefers_xdg_state_home).
/// An empty variable counts as unset (unchecked).
pub fn default_db_path(lookup: impl Fn(&str) -> Option<String>) -> Result<PathBuf, AppError> {
    let non_empty = |name: &str| lookup(name).filter(|v| !v.is_empty());
    if let Some(state) = non_empty("XDG_STATE_HOME") {
        return Ok(PathBuf::from(state).join("aos").join("events.db"));
    }
    if let Some(home) = non_empty("HOME") {
        return Ok(PathBuf::from(home)
            .join(".local/state/aos")
            .join("events.db"));
    }
    Err(AppError::NoStateDir)
}

/// Canonicalizes the deepest existing ancestor and appends the missing tail unchanged (unchecked).
fn canonical_lenient(p: &Path) -> Result<PathBuf, AppError> {
    let mut tail = Vec::new();
    let mut cur = p.to_path_buf();
    loop {
        match cur.canonicalize() {
            Ok(mut base) => {
                for part in tail.iter().rev() {
                    base.push(part);
                }
                return Ok(base);
            }
            Err(_) => {
                let (Some(name), Some(parent)) = (cur.file_name(), cur.parent()) else {
                    return Ok(p.to_path_buf());
                };
                tail.push(name.to_owned());
                cur = parent.to_path_buf();
            }
        }
    }
}

/// Fails with `DbInsideWorkdir` when the db's parent directory is inside `workdir` (test: src/app.rs::tests::db_inside_workdir_refused).
/// Compares canonical paths, so `workdir` must already be canonical (unchecked).
pub fn check_db_outside(db: &Path, workdir: &Path) -> Result<(), AppError> {
    let abs = if db.is_absolute() {
        db.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| AppError::Io {
                path: db.to_path_buf(),
                kind: e.kind(),
            })?
            .join(db)
    };
    let canon = canonical_lenient(&abs)?;
    let parent = canon.parent().unwrap_or(&canon);
    if parent.starts_with(workdir) {
        return Err(AppError::DbInsideWorkdir {
            db: db.to_path_buf(),
            workdir: workdir.to_path_buf(),
        });
    }
    Ok(())
}

pub fn canonical_workdir(workdir: &Path) -> Result<PathBuf, AppError> {
    let canon = workdir
        .canonicalize()
        .map_err(|_| AppError::BadWorkdir(workdir.to_path_buf()))?;
    if !canon.is_dir() {
        return Err(AppError::BadWorkdir(workdir.to_path_buf()));
    }
    Ok(canon)
}

fn io_err(path: &Path, e: std::io::Error) -> AppError {
    AppError::Io {
        path: path.to_path_buf(),
        kind: e.kind(),
    }
}

fn say(out: &mut (dyn Write + Send), line: &str) -> Result<(), AppError> {
    writeln!(out, "{line}").map_err(|e| AppError::Io {
        path: PathBuf::from("<output>"),
        kind: e.kind(),
    })
}

pub(crate) async fn open_log(db: &Path) -> Result<Arc<SqliteEventLog>, AppError> {
    if let Some(parent) = db.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| io_err(parent, e))?;
    }
    Ok(Arc::new(SqliteEventLog::open(db).await?))
}

pub fn new_session_id() -> String {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("run-{ms}-{:08x}", fastrand::u32(..))
}

pub(crate) async fn build_loop(
    deps: &Deps,
    log: Arc<dyn EventLog>,
    workdir: &Path,
    cfg: &SandboxConfig,
    hooks: RunHooks,
) -> Result<AgentLoop, AppError> {
    let choice = cfg.choice;
    let network = cfg.network;
    let confinement = match choice {
        SandboxChoice::None => Confinement::None,
        SandboxChoice::Bwrap => Confinement::Bubblewrap {
            extra_ro_paths: cfg.ro_paths.clone(),
        },
    };
    let sandbox = Arc::new(LocalSandbox::default());
    let id = sandbox
        .create(SandboxSpec {
            repo: workdir.to_path_buf(),
            base_rev: None,
            confinement,
            network,
            max_memory_bytes: None,
        })
        .await
        .map_err(|e| match e {
            aos_sandbox::Error::Unavailable(reason) => AppError::SandboxUnavailable(reason),
            other => AppError::Sandbox(other),
        })?;
    let tracker = Arc::new(ReadTracker::new());
    let tools = ToolSet::new(vec![
        Arc::new(ReadFile::new(tracker.clone())),
        Arc::new(WriteFile::new(tracker.clone())),
        Arc::new(EditFile::new(tracker)),
        Arc::new(Search::new()),
        Arc::new(ListFiles::new()),
        Arc::new(Bash::new(
            sandbox,
            bash_is_confined(choice, network),
            120,
            600,
        )),
    ])?;
    let ctx = ToolContext {
        sandbox: id,
        root: workdir.to_path_buf(),
    };
    let mut agent = AgentLoop::new(
        deps.provider.clone(),
        log,
        tools,
        deps.approver.clone(),
        ctx,
    );
    if let Some(cancel) = hooks.cancel {
        agent = agent.with_cancel(cancel);
    }
    if let Some(checkpointer) = hooks.checkpointer {
        agent = agent.with_checkpointer(checkpointer);
    }
    Ok(agent)
}

fn finish(
    out: &mut (dyn Write + Send),
    outcome: &RunOutcome,
    ledger: &SpendLedger,
) -> Result<i32, AppError> {
    say(out, &render_outcome(outcome, ledger.remaining()))?;
    Ok(exit_code(outcome.reason))
}

pub async fn run_task(
    opts: RunOpts,
    deps: Deps,
    db: &Path,
    out: &mut (dyn Write + Send),
) -> Result<i32, AppError> {
    let cfg = SandboxConfig::new(opts.sandbox);
    run_task_with(opts, &cfg, deps, db, out).await
}

/// `opts.sandbox` is ignored in favour of `cfg` (unchecked).
pub async fn run_task_with(
    opts: RunOpts,
    cfg: &SandboxConfig,
    deps: Deps,
    db: &Path,
    out: &mut (dyn Write + Send),
) -> Result<i32, AppError> {
    let (agent, spec) = prepare_run(opts, cfg, &deps, db, RunHooks::default()).await?;
    say(
        out,
        &format!(
            "session {}, model {}, budget {}, db {}",
            spec.session,
            spec.model.model,
            format_usd(deps.ledger.limit().cap),
            db.display()
        ),
    )?;
    let outcome = {
        let shared = Mutex::new(&mut *out);
        let ledger = deps.ledger.clone();
        let observer = move |ev: &Event| {
            if let Some(line) = render_event(ev, ledger.remaining())
                && let Ok(mut w) = shared.lock()
            {
                let _ = writeln!(w, "{line}");
            }
        };
        agent.start(spec, &observer).await?
    };
    finish(out, &outcome, &deps.ledger)
}

/// Every check of `aos run`, in its order; the log is opened only after the path and model checks (unchecked).
pub(crate) async fn prepare_run(
    opts: RunOpts,
    cfg: &SandboxConfig,
    deps: &Deps,
    db: &Path,
    hooks: RunHooks,
) -> Result<(AgentLoop, RunSpec), AppError> {
    let workdir = canonical_workdir(&opts.workdir)?;
    check_db_outside(db, &workdir)?;
    if deps.provider.capabilities(&opts.model).is_none() {
        return Err(AppError::UnknownModel(opts.model));
    }
    let model = ModelRef::new(deps.provider.provider().clone(), opts.model.clone())
        .map_err(|e| AppError::InvalidArgument(e.to_string()))?;
    let log = open_log(db).await?;
    let agent = build_loop(deps, log, &workdir, cfg, hooks).await?;
    let raw_id = opts.session.unwrap_or_else(new_session_id);
    let session = SessionId::new(raw_id).map_err(|e| AppError::InvalidArgument(e.to_string()))?;
    let spec = RunSpec {
        session,
        task: opts.task,
        model,
        effort: opts.effort,
        workdir: workdir.to_string_lossy().into_owned(),
        max_turns: opts.max_turns,
        max_output_tokens: opts.max_output_tokens,
    };
    Ok((agent, spec))
}

pub(crate) struct ResumeCheck {
    pub log: Arc<SqliteEventLog>,
    pub session: SessionId,
    pub state: SessionState,
    pub workdir: PathBuf,
}

/// Charges the session's earlier spend to `deps.ledger`; `BudgetExhausted` when it alone passes the cap (test: tests/e2e.rs::e2e_resume_after_turn_limit).
pub(crate) async fn resume_check(
    session: &str,
    deps: &Deps,
    db: &Path,
) -> Result<ResumeCheck, AppError> {
    let session = SessionId::new(session).map_err(|e| AppError::InvalidArgument(e.to_string()))?;
    let log = open_log(db).await?;
    let events = log.read(&session, 0).await?;
    if events.is_empty() {
        return Err(aos_harness::Error::SessionNotFound(session).into());
    }
    let state = aos_harness::state::project(&events)?;
    let workdir = canonical_workdir(Path::new(&state.config.workdir))?;
    check_db_outside(db, &workdir)?;
    let prior: MicroUsd = state.spend.cost;
    match deps.ledger.reserve(prior) {
        Ok(r) => r.settle(prior),
        Err(SpendError::BudgetExceeded { .. }) => {
            return Err(AppError::BudgetExhausted {
                spent: format_usd(prior),
                cap: format_usd(deps.ledger.limit().cap),
            });
        }
        Err(e) => return Err(e.into()),
    }
    Ok(ResumeCheck {
        log,
        session,
        state,
        workdir,
    })
}

/// Charges the session's earlier spend to the ledger before any model call (ADR-0015) (test: tests/e2e.rs::e2e_resume_after_turn_limit).
pub async fn resume_task(
    session: &str,
    max_turns: u32,
    deps: Deps,
    db: &Path,
    out: &mut (dyn Write + Send),
) -> Result<i32, AppError> {
    let cfg = SandboxConfig::new(SandboxChoice::None);
    resume_task_with(session, max_turns, &cfg, deps, db, out).await
}

/// The tool set must match the logged one (unchecked).
pub async fn resume_task_with(
    session: &str,
    max_turns: u32,
    cfg: &SandboxConfig,
    deps: Deps,
    db: &Path,
    out: &mut (dyn Write + Send),
) -> Result<i32, AppError> {
    let ResumeCheck {
        log,
        session,
        state,
        workdir,
    } = match resume_check(session, &deps, db).await {
        Ok(c) => c,
        Err(e @ AppError::BudgetExhausted { .. }) => {
            say(out, &e.to_string())?;
            return Ok(3);
        }
        Err(e) => return Err(e),
    };
    say(
        out,
        &format!(
            "session {session}, model {}, budget {}, db {}",
            state.config.model,
            format_usd(deps.ledger.limit().cap),
            db.display()
        ),
    )?;
    let agent = build_loop(&deps, log, &workdir, cfg, RunHooks::default()).await?;
    let outcome = {
        let shared = Mutex::new(&mut *out);
        let ledger = deps.ledger.clone();
        let observer = move |ev: &Event| {
            if let Some(line) = render_event(ev, ledger.remaining())
                && let Ok(mut w) = shared.lock()
            {
                let _ = writeln!(w, "{line}");
            }
        };
        agent.resume(&session, max_turns, &observer).await?
    };
    finish(out, &outcome, &deps.ledger)
}

/// One JSON line per event (unchecked).
pub async fn print_events(
    session: &str,
    db: &Path,
    out: &mut (dyn Write + Send),
) -> Result<i32, AppError> {
    let session = SessionId::new(session).map_err(|e| AppError::InvalidArgument(e.to_string()))?;
    let log = SqliteEventLog::open(db).await?;
    for ev in log.read(&session, 0).await? {
        let line =
            serde_json::to_string(&ev).map_err(|e| AppError::InvalidArgument(e.to_string()))?;
        say(out, &line)?;
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_db_path_prefers_xdg_state_home() {
        let p = default_db_path(|k| match k {
            "XDG_STATE_HOME" => Some("/x".into()),
            "HOME" => Some("/h".into()),
            _ => None,
        })
        .unwrap();
        assert_eq!(p, PathBuf::from("/x/aos/events.db"));
        let p = default_db_path(|k| (k == "HOME").then(|| "/h".into())).unwrap();
        assert_eq!(p, PathBuf::from("/h/.local/state/aos/events.db"));
        assert!(matches!(
            default_db_path(|_| None),
            Err(AppError::NoStateDir)
        ));
    }

    #[test]
    fn db_inside_workdir_refused() {
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path().canonicalize().unwrap();
        let inside = work.join("sub/events.db");
        assert!(matches!(
            check_db_outside(&inside, &work),
            Err(AppError::DbInsideWorkdir { .. })
        ));
        let other = tempfile::tempdir().unwrap();
        assert!(check_db_outside(&other.path().join("e.db"), &work).is_ok());
    }

    #[test]
    fn bash_confined_only_with_bwrap_and_no_network() {
        assert!(bash_is_confined(SandboxChoice::Bwrap, false));
        assert!(!bash_is_confined(SandboxChoice::Bwrap, true));
        assert!(!bash_is_confined(SandboxChoice::None, false));
        assert!(!bash_is_confined(SandboxChoice::None, true));
    }

    #[test]
    fn exit_codes_map_reasons() {
        assert_eq!(exit_code(RunEndReason::Completed), 0);
        assert_eq!(exit_code(RunEndReason::BudgetExceeded), 3);
        assert_eq!(exit_code(RunEndReason::TurnLimit), 4);
        assert_eq!(exit_code(RunEndReason::RateLimited), 5);
        assert_eq!(exit_code(RunEndReason::ModelStopped), 6);
        assert_eq!(exit_code(RunEndReason::Cancelled), 130);
        assert_eq!(exit_code(RunEndReason::Error), 1);
        assert_eq!(exit_code(RunEndReason::Unknown), 1);
    }
}
