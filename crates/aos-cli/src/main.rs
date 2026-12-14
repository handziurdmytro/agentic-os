use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use aos_cli::app::{self, AppError, Deps, RunOpts, SandboxConfig};
use aos_cli::approve::TerminalApprover;
use aos_cli::args::{BacklogCommand, CardCommand, Cli, Command, McpCommand, StatsCommand};
use aos_cli::backlog::{self, BacklogRunOpts};
use aos_cli::card::{self, CardRunOpts};
use aos_cli::distributed::{self, DistributedOpts, LedgerProvider, WorkerOpts};
use aos_cli::gateway::{self, GatewayOpts};
use aos_cli::kbview;
use aos_cli::mcp;
use aos_cli::solve::{self, SolveRunOpts};
use aos_cli::stats;
use aos_cli::ui::{self, ProviderDeps, ProviderFactory, UiState};
use aos_llm::{AnthropicProvider, ClientConfig};
use aos_model::ModelProvider;
use aos_model::spend::{SpendLedger, SpendLimit};
use clap::Parser;

struct Failure {
    code: i32,
    text: String,
}

impl From<AppError> for Failure {
    fn from(e: AppError) -> Self {
        Failure {
            code: e.exit_code(),
            text: e.to_string(),
        }
    }
}

fn config(text: String) -> Failure {
    Failure { code: 2, text }
}

fn db_path(db: Option<PathBuf>) -> Result<PathBuf, Failure> {
    match db {
        Some(p) => Ok(p),
        None => Ok(app::default_db_path(|k| std::env::var(k).ok())?),
    }
}

fn provider_deps() -> Result<ProviderDeps, AppError> {
    provider_deps_capped(None)
}

fn provider_deps_capped(budget_usd: Option<&str>) -> Result<ProviderDeps, AppError> {
    let limit = match budget_usd {
        Some(usd) => SpendLimit::from_lookup(|name| match name {
            "AOS_MAX_SPEND_USD" => Some(usd.to_owned()),
            other => std::env::var(other).ok(),
        })?,
        None => SpendLimit::from_env()?,
    };
    let ledger = Arc::new(SpendLedger::new(limit));
    let provider = AnthropicProvider::from_env(ClientConfig::default(), ledger.clone())
        .map_err(|e| AppError::InvalidArgument(e.to_string()))?;
    let provider: Arc<dyn ModelProvider> = Arc::new(provider);
    Ok(ProviderDeps { provider, ledger })
}

fn per_attempt() -> LedgerProvider {
    Arc::new(|ledger: Arc<SpendLedger>| {
        let provider = AnthropicProvider::from_env(ClientConfig::default(), ledger)
            .map_err(|e| AppError::InvalidArgument(e.to_string()))?;
        let provider: Arc<dyn ModelProvider> = Arc::new(provider);
        Ok(provider)
    })
}

fn deps() -> Result<Deps, Failure> {
    let p = provider_deps().map_err(|e| config(e.to_string()))?;
    Ok(Deps {
        provider: p.provider,
        ledger: p.ledger,
        approver: Arc::new(TerminalApprover::stdio()),
    })
}

async fn dispatch(cli: Cli) -> Result<i32, Failure> {
    let mut out = std::io::stdout();
    Ok(match cli.command {
        Command::Run(a) => {
            let db = db_path(a.db)?;
            let deps = deps()?;
            let cfg = SandboxConfig {
                choice: a.sandbox,
                ro_paths: a.ro_paths,
                network: a.network,
                allow_cmds: a.allow_cmds,
                env: Vec::new(),
                mcp: mcp::connect(a.mcp_config.as_deref(), &mut std::io::stderr()).await?,
            };
            let opts = RunOpts {
                task: a.task,
                workdir: a.workdir,
                model: a.model,
                effort: a.effort.map(Into::into),
                max_turns: a.max_turns,
                max_output_tokens: a.max_output_tokens,
                session: a.session,
                sandbox: a.sandbox,
            };
            app::run_task_with(opts, &cfg, deps, &db, &mut out).await?
        }
        Command::Resume(a) => {
            let db = db_path(a.db)?;
            let deps = deps()?;
            let cfg = SandboxConfig {
                choice: a.sandbox,
                ro_paths: a.ro_paths,
                network: a.network,
                allow_cmds: a.allow_cmds,
                env: Vec::new(),
                mcp: mcp::connect(a.mcp_config.as_deref(), &mut std::io::stderr()).await?,
            };
            app::resume_task_with(&a.session, a.max_turns, &cfg, deps, &db, &mut out).await?
        }
        Command::Ui(a) => {
            let db = db_path(a.db)?;
            let cfg = SandboxConfig {
                choice: a.sandbox,
                ro_paths: a.ro_paths,
                network: a.network,
                allow_cmds: a.allow_cmds,
                env: Vec::new(),
                mcp: mcp::connect(a.mcp_config.as_deref(), &mut std::io::stderr()).await?,
            };
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", a.port))
                .await
                .map_err(|e| config(format!("cannot listen on 127.0.0.1:{}: {e}", a.port)))?;
            let port = listener
                .local_addr()
                .map_err(|e| config(e.to_string()))?
                .port();
            let factory: ProviderFactory = Arc::new(provider_deps);
            let state = UiState::new(db, cfg, factory, port)
                .await
                .map_err(|e| config(e.to_string()))?;
            println!("aos ui: http://127.0.0.1:{port}/#token={}", state.token());
            let _ = std::io::Write::flush(&mut std::io::stdout());
            ui::http::serve(listener, state, async {
                let _ = tokio::signal::ctrl_c().await;
            })
            .await?;
            0
        }
        Command::Solve(a) => {
            let db = db_path(a.db)?;
            let deps = deps()?;
            let cfg = SandboxConfig {
                choice: a.sandbox,
                ro_paths: a.ro_paths,
                network: a.network,
                allow_cmds: a.allow_cmds,
                env: Vec::new(),
                mcp: if a.distributed {
                    mcp::McpHandle::default()
                } else {
                    mcp::connect(a.mcp_config.as_deref(), &mut std::io::stderr()).await?
                },
            };
            let workdir = match (&a.follow_up, a.workdir) {
                (Some(request), _) => solve::follow_up_workdir(&db, request).await?,
                (None, Some(w)) => w,
                (None, None) => return Err(config("--workdir is required".to_owned())),
            };
            let opts = SolveRunOpts {
                text: a.request,
                workdir,
                planner_model: a.planner_model,
                follow_up: a.follow_up.is_some(),
                request: a.follow_up,
                judge: a
                    .judge
                    .unwrap_or_else(|| solve::JudgeChoice::auto(|k| std::env::var(k).ok())),
                router: a.router,
                context: !a.no_context,
                librarian: !a.no_librarian,
                granted: solve::granted(&a.allow_mcp, &a.allow_net)?,
                parallel: usize::from(a.parallel),
            };
            if a.distributed {
                let dist = DistributedOpts {
                    bus: a.bus.unwrap_or_default(),
                    wait: Duration::from_secs(a.attempt_wait_secs),
                    gateway: a.gateway,
                };
                distributed::solve_distributed(opts, dist, &cfg, deps, per_attempt(), &db, &mut out)
                    .await?
            } else {
                solve::solve_with(opts, &cfg, deps, &db, &mut out).await?
            }
        }
        Command::Card(c) => match c.command {
            CardCommand::Run(a) => {
                let db = db_path(a.db)?;
                let env = card::with_default_env(card::parse_sandbox_env(&a.sandbox_env)?);
                let p = provider_deps_capped(a.budget_usd.as_deref())
                    .map_err(|e| config(e.to_string()))?;
                let deps = Deps {
                    provider: p.provider,
                    ledger: p.ledger,
                    approver: Arc::new(TerminalApprover::stdio()),
                };
                let cfg = SandboxConfig {
                    choice: a.sandbox,
                    ro_paths: a.ro_paths,
                    network: a.network,
                    allow_cmds: a.allow_cmds,
                    env,
                    mcp: mcp::connect(a.mcp_config.as_deref(), &mut std::io::stderr()).await?,
                };
                let opts = CardRunOpts {
                    id: a.id,
                    workdir: a.workdir.unwrap_or_else(card::default_workdir),
                    respect_tier: a.respect_tier,
                    allow_replan: a.allow_replan,
                    judge: a
                        .judge
                        .unwrap_or_else(|| solve::JudgeChoice::auto(|k| std::env::var(k).ok())),
                    router: a.router,
                    context: !a.no_context,
                    librarian: !a.no_librarian,
                    planner_model: a.planner_model,
                    request: a.request,
                };
                card::run_card(opts, &cfg, deps, &db, &mut out).await?
            }
        },
        Command::Backlog(b) => match b.command {
            BacklogCommand::Run(a) => {
                let opts = BacklogRunOpts {
                    workdir: a.workdir.unwrap_or_else(card::default_workdir),
                    filter: aos_kernel::BacklogFilter {
                        milestone: a.milestone,
                        cards: a.cards,
                        max_cards: a.max_cards,
                    },
                    parallel: usize::from(a.parallel),
                    respect_tier: a.respect_tier,
                    allow_replan: a.allow_replan,
                    dry_run: a.dry_run,
                    judge: a
                        .judge
                        .unwrap_or_else(|| solve::JudgeChoice::auto(|k| std::env::var(k).ok())),
                    router: a.router,
                    context: !a.no_context,
                    librarian: !a.no_librarian,
                    planner_model: a.planner_model,
                    request: a.request,
                };
                if opts.dry_run {
                    backlog::dry_run(&opts, &mut out)?
                } else {
                    let db = db_path(a.db)?;
                    let env = card::with_default_env(card::parse_sandbox_env(&a.sandbox_env)?);
                    let p = provider_deps_capped(a.budget_usd.as_deref())
                        .map_err(|e| config(e.to_string()))?;
                    let deps = Deps {
                        provider: p.provider,
                        ledger: p.ledger,
                        approver: Arc::new(TerminalApprover::stdio()),
                    };
                    let cfg = SandboxConfig {
                        choice: a.sandbox,
                        ro_paths: a.ro_paths,
                        network: a.network,
                        allow_cmds: a.allow_cmds,
                        env,
                        mcp: mcp::connect(a.mcp_config.as_deref(), &mut std::io::stderr()).await?,
                    };
                    backlog::run_backlog(opts, &cfg, deps, &db, &mut out).await?
                }
            }
        },
        Command::Worker(a) => {
            let db = db_path(a.db)?;
            let p = provider_deps().map_err(|e| config(e.to_string()))?;
            let deps = Deps {
                provider: p.provider,
                ledger: p.ledger,
                approver: Arc::new(aos_harness::approval::DenyAll),
            };
            let cfg = SandboxConfig {
                ro_paths: a.ro_paths,
                ..SandboxConfig::new(a.sandbox)
            };
            let opts = WorkerOpts {
                bus: a.bus,
                concurrency: usize::from(a.concurrency),
                lease: Duration::from_secs(a.lease_secs),
                name: a.name,
                gateway: a.gateway,
                judge: a
                    .judge
                    .unwrap_or_else(|| solve::JudgeChoice::auto(|k| std::env::var(k).ok())),
            };
            let stop = aos_harness::CancelToken::default();
            let on_signal = stop.clone();
            tokio::spawn(async move {
                if tokio::signal::ctrl_c().await.is_ok() {
                    on_signal.cancel();
                }
            });
            distributed::run_worker(opts, &cfg, &deps, per_attempt(), &db, stop, &mut out).await?
        }
        Command::Gateway(a) => {
            let opts = GatewayOpts {
                mcp_config: a.mcp_config,
                listen: a.listen,
                allow_remote: a.allow_remote,
            };
            gateway::run(opts, &mut out, &mut std::io::stderr(), async {
                let _ = tokio::signal::ctrl_c().await;
            })
            .await?
        }
        Command::Stats(a) => match a.command {
            Some(StatsCommand::Import(i)) => {
                let db = db_path(i.db)?;
                stats::import(&db, &i.sources, &mut out).await?;
                0
            }
            None => {
                let db = db_path(a.db)?;
                stats::show(&db, a.json, &mut out).await?;
                0
            }
        },
        Command::Kb(a) => {
            let db = db_path(a.command.target().db.clone())?;
            kbview::run(&a.command, &db, &mut out)?;
            0
        }
        Command::Mcp(a) => match a.command {
            McpCommand::List(l) => mcp::list(l.mcp_config.as_deref(), &mut out).await?,
        },
        Command::Events(a) => {
            let db = db_path(a.db)?;
            app::print_events(&a.session, &db, &mut out).await?
        }
    })
}

#[tokio::main]
async fn main() {
    let code = dispatch(Cli::parse()).await.unwrap_or_else(|f| {
        eprintln!("aos: {}", f.text);
        f.code
    });
    std::process::exit(code);
}
