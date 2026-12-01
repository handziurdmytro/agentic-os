//! Command-line arguments (clap derive).

use std::path::PathBuf;

use aos_core::Effort;
use clap::{Args, Parser, Subcommand, ValueEnum};

/// The `aos` command line. Invariant: exactly one subcommand.
#[derive(Debug, Parser)]
#[command(
    name = "aos",
    about = "Run one agent session on one model against a workdir"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

/// Subcommands of `aos`.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Start a new session.
    Run(RunArgs),
    /// Continue an unfinished session from its event log.
    Resume(ResumeArgs),
    /// Print the events of a session as JSON lines.
    Events(EventsArgs),
}

/// Thinking effort accepted on the command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum EffortArg {
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

impl From<EffortArg> for Effort {
    fn from(e: EffortArg) -> Self {
        match e {
            EffortArg::Low => Effort::Low,
            EffortArg::Medium => Effort::Medium,
            EffortArg::High => Effort::High,
            EffortArg::Xhigh => Effort::Xhigh,
            EffortArg::Max => Effort::Max,
        }
    }
}

/// Where `bash` runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum SandboxChoice {
    /// In place, unconfined (bash is irreversible and needs approval).
    None,
    /// Under bubblewrap.
    Bwrap,
}

/// Arguments of `run`.
#[derive(Debug, Args)]
pub struct RunArgs {
    /// The task for the agent.
    pub task: String,
    /// Directory the agent works in.
    #[arg(long)]
    pub workdir: PathBuf,
    #[arg(long, default_value = "claude-sonnet-5-5")]
    pub model: String,
    #[arg(long, value_enum)]
    pub effort: Option<EffortArg>,
    /// Model calls allowed in this invocation.
    #[arg(long, default_value_t = 30)]
    pub max_turns: u32,
    #[arg(long, default_value_t = 16000)]
    pub max_output_tokens: u32,
    /// Event database; must be outside the workdir.
    #[arg(long)]
    pub db: Option<PathBuf>,
    /// Session id; generated when absent.
    #[arg(long)]
    pub session: Option<String>,
    /// Where bash runs; `none` is unconfined and every bash call then needs approval.
    #[arg(long, value_enum, default_value = "bwrap")]
    pub sandbox: SandboxChoice,
    /// Extra read-only path inside the sandbox (repeatable), e.g. a toolchain directory.
    #[arg(long = "ro-path")]
    pub ro_paths: Vec<PathBuf>,
    /// Allow network inside the sandbox (bash then needs approval for every call).
    #[arg(long)]
    pub network: bool,
}

/// Arguments of `resume`.
#[derive(Debug, Args)]
pub struct ResumeArgs {
    pub session: String,
    #[arg(long, default_value_t = 30)]
    pub max_turns: u32,
    #[arg(long)]
    pub db: Option<PathBuf>,
    /// Must match the original run; the choice is not logged.
    #[arg(long, value_enum, default_value = "bwrap")]
    pub sandbox: SandboxChoice,
    #[arg(long = "ro-path")]
    pub ro_paths: Vec<PathBuf>,
    #[arg(long)]
    pub network: bool,
}

/// Arguments of `events`.
#[derive(Debug, Args)]
pub struct EventsArgs {
    pub session: String,
    #[arg(long)]
    pub db: Option<PathBuf>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_requires_workdir() {
        assert!(Cli::try_parse_from(["aos", "run", "do it"]).is_err());
    }

    #[test]
    fn run_defaults() {
        let cli = Cli::try_parse_from(["aos", "run", "do it", "--workdir", "/w"]).unwrap();
        let Command::Run(a) = cli.command else {
            panic!("expected run");
        };
        assert_eq!(a.task, "do it");
        assert_eq!(a.model, "claude-sonnet-5-5");
        assert_eq!(a.max_turns, 30);
        assert_eq!(a.max_output_tokens, 16000);
        assert_eq!(a.sandbox, SandboxChoice::Bwrap);
        assert!(a.effort.is_none() && a.db.is_none() && a.session.is_none());
    }

    #[test]
    fn sandbox_defaults_to_bwrap() {
        let cli = Cli::try_parse_from(["aos", "run", "t", "--workdir", "/w"]).unwrap();
        let Command::Run(a) = cli.command else {
            panic!("expected run");
        };
        assert_eq!(a.sandbox, SandboxChoice::Bwrap);
        assert!(!a.network && a.ro_paths.is_empty());
        let cli = Cli::try_parse_from([
            "aos",
            "resume",
            "s",
            "--ro-path",
            "/a",
            "--ro-path",
            "/b",
            "--network",
        ])
        .unwrap();
        let Command::Resume(r) = cli.command else {
            panic!("expected resume");
        };
        assert_eq!(r.ro_paths.len(), 2);
        assert!(r.network);
        assert_eq!(r.sandbox, SandboxChoice::Bwrap);
    }
}
