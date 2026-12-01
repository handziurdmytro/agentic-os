//! `aos` binary: the composition root. The only place that names the Anthropic adapter.

use std::path::PathBuf;
use std::sync::Arc;

use aos_cli::app::{self, AppError, Deps, RunOpts, SandboxConfig};
use aos_cli::approve::TerminalApprover;
use aos_cli::args::{Cli, Command};
use aos_llm::{AnthropicProvider, ClientConfig};
use aos_model::ModelProvider;
use aos_model::spend::{SpendLedger, SpendLimit};
use clap::Parser;

/// A failure with the exit code to use; config errors are 2.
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

fn deps() -> Result<Deps, Failure> {
    let limit = SpendLimit::from_env().map_err(|e| config(e.to_string()))?;
    let ledger = Arc::new(SpendLedger::new(limit));
    let provider = AnthropicProvider::from_env(ClientConfig::default(), ledger.clone())
        .map_err(|e| config(e.to_string()))?;
    let provider: Arc<dyn ModelProvider> = Arc::new(provider);
    Ok(Deps {
        provider,
        ledger,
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
            };
            app::resume_task_with(&a.session, a.max_turns, &cfg, deps, &db, &mut out).await?
        }
        Command::Events(a) => {
            let db = db_path(a.db)?;
            app::print_events(&a.session, &db, &mut out).await?
        }
    })
}

#[tokio::main]
async fn main() {
    let code = match dispatch(Cli::parse()).await {
        Ok(code) => code,
        Err(f) => {
            eprintln!("aos: {}", f.text);
            f.code
        }
    };
    std::process::exit(code);
}
