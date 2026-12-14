use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use aos_bus::{Bus, BusConfig, InMemoryBus};
use aos_harness::CancelToken;
use aos_harness::agent::DEFAULT_GUARD_THRESHOLD;
use aos_harness::approval::Approver;
use aos_kernel::{
    AgentFactory, AttemptEnv, BusRunner, LocalRunner, MAX_PARALLEL, Worker, WorkerConfig,
    WorktreeDeps,
};
use aos_model::ModelProvider;
use aos_model::spend::SpendLedger;
use aos_sandbox::LocalSandbox;
use aos_store::EventLog;
use aos_verify::CommandVerifier;

use crate::app::{self, AppError, Deps, RunHooks, SandboxConfig};
use crate::gateway;
use crate::mcp::McpHandle;
use crate::solve::{self, JudgeChoice, Remote, SolveRunOpts};

pub const BUS_PREFIX: &str = "aos";

pub type LedgerProvider =
    Arc<dyn Fn(Arc<SpendLedger>) -> Result<Arc<dyn ModelProvider>, AppError> + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BusTarget {
    Memory,
    Nats(String),
}

impl BusTarget {
    pub fn parse(raw: &str) -> Result<Self, AppError> {
        let raw = raw.trim();
        if raw == "memory" {
            return Ok(BusTarget::Memory);
        }
        if raw.starts_with("nats://") || raw.starts_with("tls://") {
            return Ok(BusTarget::Nats(raw.to_owned()));
        }
        Err(AppError::InvalidArgument(format!(
            "--bus needs `memory` or a nats:// URL, got {}",
            app::redact_url(raw)
        )))
    }

    pub fn label(&self) -> String {
        match self {
            BusTarget::Memory => "memory".to_owned(),
            BusTarget::Nats(url) => app::redact_url(url),
        }
    }
}

pub async fn connect(target: &BusTarget) -> Result<Arc<dyn Bus>, AppError> {
    match target {
        BusTarget::Memory => Ok(Arc::new(InMemoryBus::new(BusConfig::default()))),
        BusTarget::Nats(url) => nats(url).await,
    }
}

#[cfg(feature = "nats")]
async fn nats(url: &str) -> Result<Arc<dyn Bus>, AppError> {
    let bus = aos_bus::JetStreamBus::connect(url, BUS_PREFIX, BusConfig::default()).await?;
    Ok(Arc::new(bus))
}

#[cfg(not(feature = "nats"))]
async fn nats(_url: &str) -> Result<Arc<dyn Bus>, AppError> {
    Err(AppError::InvalidArgument(
        "this aos build has no NATS support; rebuild with `cargo build -p aos-cli --features nats`"
            .to_owned(),
    ))
}

pub fn check_unattended(cfg: &SandboxConfig) -> Result<(), AppError> {
    if app::bash_is_confined(cfg.choice, cfg.network) {
        return Ok(());
    }
    Err(AppError::InvalidArgument(
        "distributed attempts run unattended in worktrees and need --sandbox bwrap without --network"
            .to_owned(),
    ))
}

pub struct RunnerParts<'a> {
    pub cfg: &'a SandboxConfig,
    pub deps: &'a Deps,
    pub per_attempt: LedgerProvider,
    pub judge: JudgeChoice,
    pub jobs: PathBuf,
    pub name: String,
    pub gateway: Option<String>,
}

pub fn local_runner(
    log: Arc<dyn EventLog>,
    parts: RunnerParts<'_>,
) -> Result<LocalRunner, AppError> {
    let RunnerParts {
        cfg,
        deps,
        per_attempt,
        judge,
        jobs,
        name,
        gateway,
    } = parts;
    check_unattended(cfg)?;
    let sandbox = Arc::new(
        LocalSandbox::default()
            .with_cargo_home(app::host_cargo_home())
            .with_env(cfg.env.clone())?,
    );
    let spec = app::sandbox_spec(Path::new("/"), cfg);
    let (verifier, guard) = solve::judged(CommandVerifier::new(sandbox.clone()), judge, deps)?;
    let approver: Arc<dyn Approver> = deps.approver.clone();
    let agent_log = log.clone();
    let agent_cfg = SandboxConfig {
        mcp: McpHandle::default(),
        ..cfg.clone()
    };
    let agent_sandbox = sandbox.clone();
    let agents: AgentFactory = Arc::new(move |env: &AttemptEnv<'_>| {
        let provider = per_attempt(env.ledger.clone()).map_err(|e| e.to_string())?;
        let deps = Deps {
            provider,
            ledger: env.ledger.clone(),
            approver: approver.clone(),
        };
        app::loop_in(
            &deps,
            agent_log.clone(),
            env.root,
            &agent_cfg,
            agent_sandbox.clone(),
            env.sandbox.clone(),
            RunHooks::default(),
            Some(env.caps),
            env.tools,
        )
        .map(|agent| match &guard {
            Some(g) => agent.with_guard(g.clone(), DEFAULT_GUARD_THRESHOLD),
            None => agent,
        })
        .map_err(|e| e.to_string())
    });
    let runner = LocalRunner::new(
        log,
        Arc::new(verifier),
        agents,
        WorktreeDeps {
            sandbox,
            spec,
            dir: jobs,
        },
        deps.ledger.clone(),
    )
    .named(name);
    Ok(match gateway {
        Some(url) => runner.with_remote_tools(gateway::remote_tools(url)),
        None => runner,
    })
}

#[derive(Debug, Clone)]
pub struct WorkerOpts {
    pub bus: String,
    pub concurrency: usize,
    pub lease: Duration,
    pub name: Option<String>,
    pub judge: JudgeChoice,
    pub gateway: Option<String>,
}

pub fn check_worker(opts: &WorkerOpts, cfg: &SandboxConfig) -> Result<BusTarget, AppError> {
    let target = BusTarget::parse(&opts.bus)?;
    if target == BusTarget::Memory {
        return Err(AppError::InvalidArgument(
            "--bus memory only works inside one process; a worker needs a nats:// URL".to_owned(),
        ));
    }
    if !(1..=MAX_PARALLEL).contains(&opts.concurrency) {
        return Err(AppError::InvalidArgument(format!(
            "concurrency must be 1..={MAX_PARALLEL}, got {}",
            opts.concurrency
        )));
    }
    if opts.lease < Duration::from_secs(3) {
        return Err(AppError::InvalidArgument(
            "--lease-secs must be at least 3".to_owned(),
        ));
    }
    if let Some(url) = &opts.gateway {
        gateway::check_url(url)?;
    }
    check_unattended(cfg)?;
    Ok(target)
}

pub async fn run_worker(
    opts: WorkerOpts,
    cfg: &SandboxConfig,
    deps: &Deps,
    per_attempt: LedgerProvider,
    db: &Path,
    stop: CancelToken,
    out: &mut (dyn Write + Send),
) -> Result<i32, AppError> {
    let target = check_worker(&opts, cfg)?;
    let log = app::open_log(db).await?;
    let bus = connect(&target).await?;
    let name = opts
        .name
        .clone()
        .unwrap_or_else(|| format!("worker-{}", std::process::id()));
    let runner = local_runner(
        log,
        RunnerParts {
            cfg,
            deps,
            per_attempt,
            judge: opts.judge,
            jobs: app::state_dir(db).join("jobs"),
            name: name.clone(),
            gateway: opts.gateway.clone(),
        },
    )?;
    writeln!(
        out,
        "worker {name}: bus {}, db {}, concurrency {}, lease {}s, MCP gateway {}",
        target.label(),
        app::db_label(db),
        opts.concurrency,
        opts.lease.as_secs(),
        opts.gateway.as_deref().unwrap_or("none")
    )
    .map_err(|e| AppError::Io {
        path: PathBuf::from("<output>"),
        kind: e.kind(),
    })?;
    let worker = Worker::new(
        bus,
        runner,
        WorkerConfig {
            lease: opts.lease,
            concurrency: opts.concurrency,
            ..WorkerConfig::default()
        },
    );
    worker.run(stop).await;
    Ok(0)
}

#[derive(Debug)]
pub struct GatewayPlan {
    pub url: String,
    pub key: Option<aos_mcp::GatewayKey>,
}

pub fn check_distributed(
    opts: &SolveRunOpts,
    bus: &str,
    gateway_url: Option<&str>,
    lookup: impl Fn(&str) -> Option<String>,
    cfg: &SandboxConfig,
) -> Result<(BusTarget, Option<GatewayPlan>), AppError> {
    let mcp = gateway::has_mcp_grants(&opts.granted);
    let plan = match gateway_url {
        None if mcp => {
            return Err(AppError::InvalidArgument(
                "--allow-mcp with --distributed needs --gateway URL (an `aos gateway` holding the MCP secrets) and AOS_GATEWAY_KEY"
                    .to_owned(),
            ));
        }
        None => None,
        Some(url) => Some(GatewayPlan {
            url: gateway::check_url(url)?,
            key: if mcp {
                Some(gateway::key(lookup)?)
            } else {
                None
            },
        }),
    };
    let target = BusTarget::parse(bus)?;
    check_unattended(cfg)?;
    Ok((target, plan))
}

#[allow(clippy::too_many_arguments)]
pub struct DistributedOpts {
    pub bus: String,
    pub wait: Duration,
    pub gateway: Option<String>,
}

pub async fn solve_distributed(
    opts: SolveRunOpts,
    dist: DistributedOpts,
    cfg: &SandboxConfig,
    deps: Deps,
    per_attempt: LedgerProvider,
    db: &Path,
    out: &mut (dyn Write + Send),
) -> Result<i32, AppError> {
    let DistributedOpts { bus, wait, gateway } = dist;
    let (target, plan) = check_distributed(
        &opts,
        &bus,
        gateway.as_deref(),
        |k| std::env::var(k).ok(),
        cfg,
    )?;
    let bus = connect(&target).await?;
    let mut workers = Vec::new();
    if target == BusTarget::Memory {
        let log = app::open_log(db).await?;
        for i in 0..opts.parallel.max(1) {
            let runner = local_runner(
                log.clone(),
                RunnerParts {
                    cfg,
                    deps: &deps,
                    per_attempt: per_attempt.clone(),
                    judge: opts.judge,
                    jobs: app::state_dir(db).join("jobs"),
                    name: format!("local-{i}"),
                    gateway: plan.as_ref().map(|p| p.url.clone()),
                },
            )?;
            workers.push(Worker::new(
                bus.clone(),
                runner,
                WorkerConfig {
                    poll: Duration::from_millis(50),
                    ..WorkerConfig::default()
                },
            ));
        }
    }
    let mut runner = BusRunner::new(bus).with_wait(Some(wait));
    if let Some(key) = plan.and_then(|p| p.key) {
        runner = runner.with_tokens(gateway::issuer(key, wait));
    }
    let runner = Arc::new(runner);
    solve::solve_remote(opts, cfg, deps, db, out, Some(Remote { runner, workers })).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::args::SandboxChoice;

    fn opts(bus: &str) -> WorkerOpts {
        WorkerOpts {
            bus: bus.to_owned(),
            concurrency: 1,
            lease: Duration::from_secs(60),
            name: None,
            judge: JudgeChoice::None,
            gateway: None,
        }
    }

    #[test]
    fn bus_targets_parse_and_never_echo_a_password() {
        assert_eq!(BusTarget::parse("memory").unwrap(), BusTarget::Memory);
        assert_eq!(
            BusTarget::parse("nats://u:secret@h:4222").unwrap().label(),
            "nats://***@h:4222"
        );
        let err = BusTarget::parse("redis://u:secret@h")
            .unwrap_err()
            .to_string();
        assert!(!err.contains("secret"), "{err}");
    }

    #[test]
    fn a_worker_refuses_the_memory_bus_and_an_unconfined_sandbox() {
        let bwrap = SandboxConfig::new(SandboxChoice::Bwrap);
        let err = check_worker(&opts("memory"), &bwrap)
            .unwrap_err()
            .to_string();
        assert!(err.contains("only works inside one process"), "{err}");
        let none = SandboxConfig::new(SandboxChoice::None);
        let err = check_worker(&opts("nats://h:4222"), &none)
            .unwrap_err()
            .to_string();
        assert!(err.contains("--sandbox bwrap"), "{err}");
        let mut zero = opts("nats://h:4222");
        zero.concurrency = 0;
        assert!(check_worker(&zero, &bwrap).is_err());
        assert_eq!(
            check_worker(&opts("nats://h:4222"), &bwrap).unwrap(),
            BusTarget::Nats("nats://h:4222".into())
        );
    }

    #[test]
    fn distributed_mcp_grants_need_a_gateway_and_a_key() {
        let solve = SolveRunOpts {
            text: "t".into(),
            workdir: PathBuf::from("/tmp"),
            planner_model: None,
            request: None,
            judge: JudgeChoice::None,
            router: crate::solve::RouterChoice::Policy,
            follow_up: false,
            context: false,
            librarian: false,
            granted: crate::solve::granted(&["github/search".into()], &[]).unwrap(),
            parallel: 2,
        };
        let bwrap = SandboxConfig::new(SandboxChoice::Bwrap);
        let key = |k: &str| (k == "AOS_GATEWAY_KEY").then(|| "k".repeat(40));
        let err = check_distributed(&solve, "memory", None, key, &bwrap)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("--allow-mcp") && err.contains("--gateway"),
            "{err}"
        );
        let err = check_distributed(
            &solve,
            "memory",
            Some("http://127.0.0.1:7878"),
            |_| None,
            &bwrap,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("AOS_GATEWAY_KEY is not set"), "{err}");
        let err = check_distributed(&solve, "memory", Some("ftp://h"), key, &bwrap)
            .unwrap_err()
            .to_string();
        assert!(err.contains("gateway URL"), "{err}");
        let (_, plan) = check_distributed(
            &solve,
            "memory",
            Some("http://127.0.0.1:7878/"),
            key,
            &bwrap,
        )
        .unwrap();
        let plan = plan.unwrap();
        assert_eq!(plan.url, "http://127.0.0.1:7878");
        assert!(plan.key.is_some());
        let plain = SolveRunOpts {
            granted: Default::default(),
            ..solve
        };
        let (_, plan) = check_distributed(
            &plain,
            "memory",
            Some("http://127.0.0.1:7878"),
            |_| None,
            &bwrap,
        )
        .unwrap();
        assert!(plan.unwrap().key.is_none());
        assert!(
            check_distributed(&plain, "memory", None, |_| None, &bwrap)
                .unwrap()
                .1
                .is_none()
        );
    }

    #[test]
    fn a_worker_checks_its_gateway_url() {
        let bwrap = SandboxConfig::new(SandboxChoice::Bwrap);
        let mut o = opts("nats://h:4222");
        o.gateway = Some("http://u:p@h:1".into());
        assert!(check_worker(&o, &bwrap).is_err());
        o.gateway = Some("http://127.0.0.1:7878".into());
        assert!(check_worker(&o, &bwrap).is_ok());
    }

    #[test]
    fn postgres_dbs_are_labelled_without_the_password_and_skip_the_workdir_check() {
        let url = Path::new("postgres://aos:hunter2@db.local:5432/aos?sslmode=require");
        assert!(app::db_url(url).is_some());
        let label = app::db_label(url);
        assert_eq!(label, "postgres://***@db.local:5432/aos?sslmode=require");
        assert!(app::check_db_outside(url, Path::new("/")).is_ok());
        assert_eq!(app::db_label(Path::new("/s/events.db")), "/s/events.db");
        assert_eq!(
            app::state_dir(Path::new("/s/events.db")),
            PathBuf::from("/s")
        );
        assert!(app::db_url(Path::new("/s/events.db")).is_none());
    }

    #[test]
    fn worker_and_distributed_solve_flags_parse() {
        use clap::Parser;
        let cli = crate::args::Cli::try_parse_from([
            "aos",
            "worker",
            "--bus",
            "nats://h:4222",
            "--db",
            "postgres://u@h/aos",
            "--concurrency",
            "3",
        ])
        .unwrap();
        let crate::args::Command::Worker(w) = cli.command else {
            panic!("not a worker command");
        };
        assert_eq!((w.concurrency, w.lease_secs), (3, 60));
        let cli = crate::args::Cli::try_parse_from([
            "aos",
            "solve",
            "do it",
            "--workdir",
            "/w",
            "--distributed",
            "--bus",
            "memory",
        ])
        .unwrap();
        let crate::args::Command::Solve(a) = cli.command else {
            panic!("not a solve command");
        };
        assert!(a.distributed);
        assert_eq!(a.bus.as_deref(), Some("memory"));
        assert!(crate::args::Cli::try_parse_from(["aos", "solve", "x", "--distributed"]).is_err());
        assert!(
            crate::args::Cli::try_parse_from(["aos", "solve", "x", "--bus", "memory"]).is_err()
        );
    }

    #[test]
    fn gateway_flags_parse() {
        use clap::Parser;
        let parse = |args: &[&str]| crate::args::Cli::try_parse_from(args);
        let crate::args::Command::Gateway(g) = parse(&["aos", "gateway"]).unwrap().command else {
            panic!("not a gateway command");
        };
        assert_eq!(
            (g.listen.as_str(), g.allow_remote),
            ("127.0.0.1:7878", false)
        );
        assert!(g.mcp_config.is_none());
        let crate::args::Command::Gateway(g) = parse(&[
            "aos",
            "gateway",
            "--mcp-config",
            "/c/mcp.toml",
            "--listen",
            "0.0.0.0:9000",
            "--allow-remote",
        ])
        .unwrap()
        .command
        else {
            panic!("not a gateway command");
        };
        assert_eq!(g.listen, "0.0.0.0:9000");
        assert!(g.allow_remote);
        let crate::args::Command::Solve(a) = parse(&[
            "aos",
            "solve",
            "x",
            "--workdir",
            "/w",
            "--distributed",
            "--bus",
            "memory",
            "--gateway",
            "http://127.0.0.1:7878",
            "--allow-mcp",
            "fake/secret",
        ])
        .unwrap()
        .command
        else {
            panic!("not a solve command");
        };
        assert_eq!(a.gateway.as_deref(), Some("http://127.0.0.1:7878"));
        assert!(parse(&["aos", "solve", "x", "--gateway", "http://h:1"]).is_err());
        let crate::args::Command::Worker(w) = parse(&[
            "aos",
            "worker",
            "--bus",
            "nats://h:4222",
            "--gateway",
            "http://127.0.0.1:7878",
        ])
        .unwrap()
        .command
        else {
            panic!("not a worker command");
        };
        assert_eq!(w.gateway.as_deref(), Some("http://127.0.0.1:7878"));
    }

    #[cfg(not(feature = "nats"))]
    #[tokio::test]
    async fn a_build_without_nats_says_how_to_get_it() {
        let err = connect(&BusTarget::Nats("nats://h:4222".into()))
            .await
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("--features nats"), "{err}");
    }
}
