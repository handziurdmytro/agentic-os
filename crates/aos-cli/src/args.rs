use std::path::PathBuf;

use aos_core::Effort;
use clap::{Args, Parser, Subcommand, ValueEnum};

#[derive(Debug, Parser)]
#[command(
    name = "aos",
    about = "Run one agent session on one model against a workdir"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    #[command(about = "Start a new session")]
    Run(RunArgs),
    #[command(about = "Continue an unfinished session from its event log")]
    Resume(ResumeArgs),
    #[command(about = "Print the events of a session as JSON lines")]
    Events(EventsArgs),
    #[command(
        about = "Plan a request into verifiable nodes and run each on the cheapest model rung that passes its verify commands"
    )]
    Solve(SolveArgs),
    #[command(
        about = "Serve the local web UI on 127.0.0.1: start, watch, approve, stop, resume and roll back runs"
    )]
    Ui(UiArgs),
    #[command(
        about = "Routing statistics: buckets and router picks; `import` copies attempts from other event databases"
    )]
    Stats(StatsArgs),
    #[command(
        about = "Read the knowledge base AOS uses for a workdir: the repository kb/ (read-only) and the learned kb"
    )]
    Kb(KbArgs),
    #[command(
        about = "MCP servers: `list` connects to each configured server and prints its tools"
    )]
    Mcp(McpArgs),
    #[command(
        about = "Run node attempts published by `aos solve --distributed`: pull from the bus, run each in a worktree, write to the shared event log"
    )]
    Worker(WorkerArgs),
    #[command(
        about = "Serve granted MCP tools to `aos worker` processes over HTTP: holds the MCP secrets, checks the session token of every call (needs AOS_GATEWAY_KEY)"
    )]
    Gateway(GatewayArgs),
    #[command(
        about = "Task cards from tasks/: `run` executes one card through the kernel and writes its attempts, status, report and routing row"
    )]
    Card(CardArgs),
    #[command(
        about = "The backlog of task cards in tasks/: `run` executes every ready todo card as one task graph and records each card's attempts, status, report and routing rows"
    )]
    Backlog(BacklogArgs),
}

#[derive(Debug, Args)]
pub struct BacklogArgs {
    #[command(subcommand)]
    pub command: BacklogCommand,
}

#[derive(Debug, Subcommand)]
pub enum BacklogCommand {
    #[command(
        about = "Run the ready todo cards as one task graph (node ids = card ids, deps from the cards); a blocked card stops only its dependants; no commit"
    )]
    Run(BacklogRunArgs),
}

#[derive(Debug, Args)]
pub struct BacklogRunArgs {
    #[arg(
        long,
        help = "Repository root holding tasks/ (default: the git top level of the current directory)"
    )]
    pub workdir: Option<PathBuf>,
    #[arg(long, value_name = "M", help = "Only cards of this milestone, e.g. M8")]
    pub milestone: Option<String>,
    #[arg(
        long,
        value_name = "IDS",
        value_delimiter = ',',
        help = "Only these cards, comma separated, e.g. T-0001,T-0002"
    )]
    pub cards: Vec<String>,
    #[arg(
        long = "max-cards",
        value_name = "N",
        help = "Run at most N cards, the first N in dependency order"
    )]
    pub max_cards: Option<usize>,
    #[arg(
        long,
        value_name = "N",
        default_value_t = 1,
        value_parser = clap::value_parser!(u8).range(1..=8),
        help = "Run up to N cards at once, each in its own git worktree, when their write scopes (without tasks/** and kb/**) cannot overlap"
    )]
    pub parallel: u8,
    #[arg(
        long = "respect-tier",
        help = "Use each card's tier, effort and advisor as the floor of its first rung; by default AOS routes on its own"
    )]
    pub respect_tier: bool,
    #[arg(
        long = "allow-replan",
        help = "When a card's ladder is exhausted, let the planner re-plan; by default the card is blocked and only its dependants stop"
    )]
    pub allow_replan: bool,
    #[arg(
        long = "dry-run",
        help = "Print the selected graph, its waves and the skipped cards; no model call and no file change"
    )]
    pub dry_run: bool,
    #[arg(
        long = "budget-usd",
        value_name = "USD",
        help = "Spend cap for the whole backlog in USD; overrides AOS_MAX_SPEND_USD"
    )]
    pub budget_usd: Option<String>,
    #[arg(long, help = "Event database; must be outside the workdir")]
    pub db: Option<PathBuf>,
    #[arg(long, help = "Request id; default backlog-<time>")]
    pub request: Option<String>,
    #[arg(
        long,
        help = "Planner model for --allow-replan (default claude-opus-5-5)"
    )]
    pub planner_model: Option<String>,
    #[arg(
        long,
        value_enum,
        help = "Judge of acceptance criteria after the verify commands pass (default jev when JEV_API_KEY is set, else model)"
    )]
    pub judge: Option<crate::solve::JudgeChoice>,
    #[arg(
        long,
        value_enum,
        default_value = "stats",
        help = "How the first rung is chosen; stats behaves like policy until the event database holds 20 observations of a bucket"
    )]
    pub router: crate::solve::RouterChoice,
    #[arg(long, help = "Run every attempt without a context pack")]
    pub no_context: bool,
    #[arg(
        long,
        help = "Do not turn failed attempts into lessons in the learned knowledge base"
    )]
    pub no_librarian: bool,
    #[arg(
        long,
        value_enum,
        default_value = "bwrap",
        help = "Where bash and the verify commands run; `none` is unconfined and every bash call then needs approval"
    )]
    pub sandbox: SandboxChoice,
    #[arg(
        long = "ro-path",
        help = "Extra read-only path inside the sandbox (repeatable), e.g. a toolchain directory"
    )]
    pub ro_paths: Vec<PathBuf>,
    #[arg(
        long,
        help = "Allow network inside the sandbox (bash then needs approval for every call)"
    )]
    pub network: bool,
    #[arg(
        long = "allow-cmd",
        help = "Command prefix (repeatable) that unconfined bash runs without approval"
    )]
    pub allow_cmds: Vec<String>,
    #[arg(
        long = "sandbox-env",
        value_name = "NAME=VALUE",
        help = "Environment variable for every sandboxed command (repeatable); secret-like names are refused; default CARGO_BUILD_JOBS=2"
    )]
    pub sandbox_env: Vec<String>,
    #[arg(
        long = "mcp-config",
        value_name = "PATH",
        help = "MCP server config (TOML); default ~/.config/aos/mcp.toml when that file exists"
    )]
    pub mcp_config: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct CardArgs {
    #[command(subcommand)]
    pub command: CardCommand,
}

#[derive(Debug, Subcommand)]
pub enum CardCommand {
    #[command(
        about = "Run one task card as a one-node plan: validate it, check its deps, route, attempt, verify, escalate, then record attempts, status, report and routing row (no commit)"
    )]
    Run(CardRunArgs),
}

#[derive(Debug, Args)]
pub struct CardRunArgs {
    #[arg(help = "Card id, e.g. T-0075 (tasks/T-0075.json)")]
    pub id: String,
    #[arg(
        long,
        help = "Repository root holding tasks/ (default: the git top level of the current directory)"
    )]
    pub workdir: Option<PathBuf>,
    #[arg(
        long = "respect-tier",
        help = "Use the card's tier, effort and advisor as a floor for the first rung; by default AOS routes on its own"
    )]
    pub respect_tier: bool,
    #[arg(
        long = "allow-replan",
        help = "After the ladder is exhausted, let the planner re-plan the card's remaining work; by default the card is the plan and the run ends blocked"
    )]
    pub allow_replan: bool,
    #[arg(
        long,
        value_name = "N",
        default_value_t = 1,
        value_parser = clap::value_parser!(u8).range(1..=8),
        help = "Accepted for symmetry with solve; one card is one node, so it has no effect"
    )]
    pub parallel: u8,
    #[arg(
        long = "budget-usd",
        value_name = "USD",
        help = "Spend cap for this run in USD; overrides AOS_MAX_SPEND_USD"
    )]
    pub budget_usd: Option<String>,
    #[arg(long, help = "Event database; must be outside the workdir")]
    pub db: Option<PathBuf>,
    #[arg(long, help = "Request id; default card-<ID>-<time>")]
    pub request: Option<String>,
    #[arg(
        long,
        help = "Planner model for --allow-replan (default claude-opus-5-5)"
    )]
    pub planner_model: Option<String>,
    #[arg(
        long,
        value_enum,
        help = "Judge of acceptance criteria after the verify commands pass (default jev when JEV_API_KEY is set, else model)"
    )]
    pub judge: Option<crate::solve::JudgeChoice>,
    #[arg(
        long,
        value_enum,
        default_value = "stats",
        help = "How the first rung is chosen; stats behaves like policy until the event database holds 20 observations of a bucket"
    )]
    pub router: crate::solve::RouterChoice,
    #[arg(long, help = "Run every attempt without a context pack")]
    pub no_context: bool,
    #[arg(
        long,
        help = "Do not turn failed attempts into lessons in the learned knowledge base"
    )]
    pub no_librarian: bool,
    #[arg(
        long,
        value_enum,
        default_value = "bwrap",
        help = "Where bash and the verify commands run; `none` is unconfined and every bash call then needs approval"
    )]
    pub sandbox: SandboxChoice,
    #[arg(
        long = "ro-path",
        help = "Extra read-only path inside the sandbox (repeatable), e.g. a toolchain directory"
    )]
    pub ro_paths: Vec<PathBuf>,
    #[arg(
        long,
        help = "Allow network inside the sandbox (bash then needs approval for every call)"
    )]
    pub network: bool,
    #[arg(
        long = "allow-cmd",
        help = "Command prefix (repeatable) that unconfined bash runs without approval"
    )]
    pub allow_cmds: Vec<String>,
    #[arg(
        long = "sandbox-env",
        value_name = "NAME=VALUE",
        help = "Environment variable for every sandboxed command (repeatable); secret-like names (*KEY*, *TOKEN*, *SECRET*, *PASSWORD*, ANTHROPIC_*, JEV_*, AOS_GATEWAY_*) are refused; default CARGO_BUILD_JOBS=2"
    )]
    pub sandbox_env: Vec<String>,
    #[arg(
        long = "mcp-config",
        value_name = "PATH",
        help = "MCP server config (TOML); default ~/.config/aos/mcp.toml when that file exists"
    )]
    pub mcp_config: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct GatewayArgs {
    #[arg(
        long = "mcp-config",
        value_name = "PATH",
        help = "MCP server config (TOML); default ~/.config/aos/mcp.toml when that file exists"
    )]
    pub mcp_config: Option<PathBuf>,
    #[arg(
        long,
        value_name = "IP:PORT",
        default_value = "127.0.0.1:7878",
        help = "Listen address; plain HTTP, loopback only unless --allow-remote"
    )]
    pub listen: String,
    #[arg(
        long = "allow-remote",
        help = "Allow a non-loopback --listen address; put the gateway behind a TLS proxy"
    )]
    pub allow_remote: bool,
}

#[derive(Debug, Args)]
pub struct WorkerArgs {
    #[arg(
        long,
        help = "Event database shared with the coordinator: a SQLite path or a postgres:// URL"
    )]
    pub db: Option<PathBuf>,
    #[arg(
        long,
        value_name = "URL",
        help = "Work queue: a nats:// URL (needs a build with --features nats); `memory` is refused"
    )]
    pub bus: String,
    #[arg(
        long,
        value_name = "N",
        default_value_t = 1,
        value_parser = clap::value_parser!(u8).range(1..=8),
        help = "Attempts run at once by this worker (1..=8)"
    )]
    pub concurrency: u8,
    #[arg(
        long = "lease-secs",
        value_name = "SECS",
        default_value_t = 60,
        help = "Job lease; the worker extends it every third of the lease while an attempt runs, and a dead worker's job is redelivered after it"
    )]
    pub lease_secs: u64,
    #[arg(long, help = "Name recorded in attempt reports (default worker-<pid>)")]
    pub name: Option<String>,
    #[arg(
        long,
        value_enum,
        help = "Judge of acceptance criteria after the verify commands pass (default jev when JEV_API_KEY is set, else model)"
    )]
    pub judge: Option<crate::solve::JudgeChoice>,
    #[arg(
        long,
        value_enum,
        default_value = "bwrap",
        help = "Where bash and the verify commands run; a worker needs bwrap"
    )]
    pub sandbox: SandboxChoice,
    #[arg(
        long,
        value_name = "URL",
        help = "MCP gateway (`aos gateway`) for jobs that carry an MCP session token; without it such jobs fail"
    )]
    pub gateway: Option<String>,
    #[arg(
        long = "ro-path",
        help = "Extra read-only path inside the sandbox (repeatable), e.g. a toolchain directory"
    )]
    pub ro_paths: Vec<PathBuf>,
}

#[derive(Debug, Args)]
pub struct McpArgs {
    #[command(subcommand)]
    pub command: McpCommand,
}

#[derive(Debug, Subcommand)]
pub enum McpCommand {
    #[command(
        about = "Connect to every configured MCP server and print server, tool, risk and errors; exit 1 if a server failed"
    )]
    List(McpListArgs),
}

#[derive(Debug, Args)]
pub struct McpListArgs {
    #[arg(
        long = "mcp-config",
        value_name = "PATH",
        help = "MCP server config (TOML); default ~/.config/aos/mcp.toml"
    )]
    pub mcp_config: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct KbTarget {
    #[arg(
        long,
        default_value = ".",
        help = "Project directory; selects <workdir>/kb and the learned kb of this project"
    )]
    pub workdir: PathBuf,
    #[arg(long, help = "Event database; defaults to the per-user one")]
    pub db: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct KbArgs {
    #[command(subcommand)]
    pub command: KbCommand,
}

#[derive(Debug, Subcommand)]
pub enum KbCommand {
    #[command(about = "List entries: id, type, root, status, last_verified, summary")]
    List(KbListArgs),
    #[command(about = "Search entries by text")]
    Search(KbSearchArgs),
    #[command(about = "Print the full markdown of one entry and its file path")]
    Show(KbShowArgs),
    #[command(about = "Print the directory of the learned kb of the workdir")]
    Path(KbPathArgs),
}

impl KbCommand {
    pub fn target(&self) -> &KbTarget {
        match self {
            KbCommand::List(a) => &a.target,
            KbCommand::Search(a) => &a.target,
            KbCommand::Show(a) => &a.target,
            KbCommand::Path(a) => &a.target,
        }
    }
}

#[derive(Debug, Args)]
pub struct KbListArgs {
    #[command(flatten)]
    pub target: KbTarget,
    #[arg(long, help = "Print the entries as JSON")]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct KbSearchArgs {
    #[arg(help = "Search text")]
    pub query: String,
    #[arg(long, default_value_t = 10, help = "Most hits to print")]
    pub limit: usize,
    #[command(flatten)]
    pub target: KbTarget,
    #[arg(long, help = "Print the hits as JSON")]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct KbShowArgs {
    #[arg(help = "Entry id")]
    pub id: String,
    #[command(flatten)]
    pub target: KbTarget,
}

#[derive(Debug, Args)]
pub struct KbPathArgs {
    #[command(flatten)]
    pub target: KbTarget,
}

#[derive(Debug, Args)]
#[command(args_conflicts_with_subcommands = true)]
pub struct StatsArgs {
    #[command(subcommand)]
    pub command: Option<StatsCommand>,
    #[arg(long, help = "Event database; defaults to the per-user one")]
    pub db: Option<PathBuf>,
    #[arg(long, help = "Print the buckets and router picks as JSON")]
    pub json: bool,
}

#[derive(Debug, Subcommand)]
pub enum StatsCommand {
    #[command(
        about = "Copy request sessions that hold routing attempts from other event databases into the main one; sessions already present are skipped"
    )]
    Import(ImportArgs),
}

#[derive(Debug, Args)]
pub struct ImportArgs {
    #[arg(required = true, help = "Event databases to import from")]
    pub sources: Vec<PathBuf>,
    #[arg(long, help = "Main event database; defaults to the per-user one")]
    pub db: Option<PathBuf>,
}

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum SandboxChoice {
    #[value(help = "In place, unconfined (bash is irreversible and needs approval)")]
    None,
    #[value(help = "Under bubblewrap")]
    Bwrap,
}

#[derive(Debug, Args)]
pub struct RunArgs {
    #[arg(help = "The task for the agent")]
    pub task: String,
    #[arg(long, help = "Directory the agent works in")]
    pub workdir: PathBuf,
    #[arg(long, default_value = "claude-sonnet-5-5")]
    pub model: String,
    #[arg(long, value_enum)]
    pub effort: Option<EffortArg>,
    #[arg(
        long,
        default_value_t = 30,
        help = "Model calls allowed in this invocation"
    )]
    pub max_turns: u32,
    #[arg(long, default_value_t = 16000)]
    pub max_output_tokens: u32,
    #[arg(long, help = "Event database; must be outside the workdir")]
    pub db: Option<PathBuf>,
    #[arg(long, help = "Session id; generated when absent")]
    pub session: Option<String>,
    #[arg(
        long,
        value_enum,
        default_value = "bwrap",
        help = "Where bash runs; `none` is unconfined and every bash call then needs approval"
    )]
    pub sandbox: SandboxChoice,
    #[arg(
        long = "ro-path",
        help = "Extra read-only path inside the sandbox (repeatable), e.g. a toolchain directory"
    )]
    pub ro_paths: Vec<PathBuf>,
    #[arg(
        long,
        help = "Allow network inside the sandbox (bash then needs approval for every call)"
    )]
    pub network: bool,
    #[arg(
        long = "allow-cmd",
        help = "Command prefix (repeatable, e.g. \"cargo test\") that unconfined bash runs without approval"
    )]
    pub allow_cmds: Vec<String>,
    #[arg(
        long = "mcp-config",
        value_name = "PATH",
        help = "MCP server config (TOML); default ~/.config/aos/mcp.toml when that file exists"
    )]
    pub mcp_config: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct ResumeArgs {
    pub session: String,
    #[arg(long, default_value_t = 30)]
    pub max_turns: u32,
    #[arg(long)]
    pub db: Option<PathBuf>,
    #[arg(
        long,
        value_enum,
        default_value = "bwrap",
        help = "Must match the original run; the choice is not logged"
    )]
    pub sandbox: SandboxChoice,
    #[arg(long = "ro-path")]
    pub ro_paths: Vec<PathBuf>,
    #[arg(long)]
    pub network: bool,
    #[arg(
        long = "allow-cmd",
        help = "Command prefix (repeatable) that unconfined bash runs without approval"
    )]
    pub allow_cmds: Vec<String>,
    #[arg(
        long = "mcp-config",
        value_name = "PATH",
        help = "MCP server config (TOML); default ~/.config/aos/mcp.toml when that file exists"
    )]
    pub mcp_config: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct SolveArgs {
    #[arg(help = "The request to plan and solve, or with --follow-up the follow-up message")]
    pub request: String,
    #[arg(
        long,
        required_unless_present = "follow_up",
        conflicts_with = "follow_up",
        help = "Directory every node works in and is verified in"
    )]
    pub workdir: Option<PathBuf>,
    #[arg(
        long,
        value_name = "REQUEST",
        help = "Continue an ended request with a new planning round in the same request session and workdir; the earlier spend counts toward the cap"
    )]
    pub follow_up: Option<String>,
    #[arg(
        long,
        help = "Planner model id (default claude-opus-5-5 at high effort; sonnet runs at medium)"
    )]
    pub planner_model: Option<String>,
    #[arg(long, help = "Event database; must be outside the workdir")]
    pub db: Option<PathBuf>,
    #[arg(
        long,
        value_enum,
        help = "Judge of acceptance criteria after the verify commands pass (default jev when JEV_API_KEY is set, else model)"
    )]
    pub judge: Option<crate::solve::JudgeChoice>,
    #[arg(
        long,
        value_enum,
        default_value = "stats",
        help = "How the first rung of each node is chosen; stats behaves like policy until the event database holds 20 observations of a bucket"
    )]
    pub router: crate::solve::RouterChoice,
    #[arg(
        long,
        help = "Run every attempt without a context pack (no knowledge base entries or file excerpts in the task), for A/B evals"
    )]
    pub no_context: bool,
    #[arg(
        long,
        help = "Do not turn this request's failed attempts into lessons in the learned knowledge base (lessons need the context pack; --no-context turns them off too)"
    )]
    pub no_librarian: bool,
    #[arg(
        long,
        value_enum,
        default_value = "bwrap",
        help = "Where bash and the verify commands run; `none` is unconfined and every bash call then needs approval"
    )]
    pub sandbox: SandboxChoice,
    #[arg(
        long = "ro-path",
        help = "Extra read-only path inside the sandbox (repeatable), e.g. a toolchain directory"
    )]
    pub ro_paths: Vec<PathBuf>,
    #[arg(
        long,
        help = "Allow network inside the sandbox (bash then needs approval for every call)"
    )]
    pub network: bool,
    #[arg(
        long = "allow-cmd",
        help = "Command prefix (repeatable) that unconfined bash runs without approval"
    )]
    pub allow_cmds: Vec<String>,
    #[arg(
        long = "mcp-config",
        value_name = "PATH",
        help = "MCP server config (TOML); default ~/.config/aos/mcp.toml when that file exists"
    )]
    pub mcp_config: Option<PathBuf>,
    #[arg(
        long = "allow-mcp",
        value_name = "SERVER/TOOL",
        help = "Grant every node one MCP tool (repeatable); TOOL `*` grants every tool of the server"
    )]
    pub allow_mcp: Vec<String>,
    #[arg(
        long = "allow-net",
        value_name = "HOST",
        help = "Grant every node outbound connections to this host (repeatable)"
    )]
    pub allow_net: Vec<String>,
    #[arg(
        long,
        value_name = "N",
        default_value_t = 1,
        value_parser = clap::value_parser!(u8).range(1..=8),
        help = "Run up to N ready nodes with disjoint write scopes at once, each attempt in its own git worktree (1..=8; default 1 runs in place, one node at a time)"
    )]
    pub parallel: u8,
    #[arg(
        long,
        requires = "bus",
        help = "Publish every attempt to the bus for `aos worker` processes; needs a git workdir at its repo top level and --sandbox bwrap"
    )]
    pub distributed: bool,
    #[arg(
        long,
        value_name = "URL",
        requires = "distributed",
        help = "Work queue for --distributed: a nats:// URL (needs --features nats) or `memory` for in-process workers (one per --parallel)"
    )]
    pub bus: Option<String>,
    #[arg(
        long = "attempt-wait-secs",
        value_name = "SECS",
        default_value_t = 3600,
        help = "With --distributed, how long to wait for an attempt's result before failing it; its reserved budget stays charged"
    )]
    pub attempt_wait_secs: u64,
    #[arg(
        long,
        value_name = "URL",
        requires = "distributed",
        help = "With --distributed, the `aos gateway` workers call for --allow-mcp tools; each attempt gets a session token signed with AOS_GATEWAY_KEY, valid for --attempt-wait-secs"
    )]
    pub gateway: Option<String>,
}

#[derive(Debug, Args)]
pub struct EventsArgs {
    pub session: String,
    #[arg(long)]
    pub db: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct UiArgs {
    #[arg(
        long,
        default_value_t = 7700,
        help = "Port on 127.0.0.1; 0 picks a free one"
    )]
    pub port: u16,
    #[arg(long, help = "Event database; must be outside every workdir")]
    pub db: Option<PathBuf>,
    #[arg(
        long,
        value_enum,
        default_value = "bwrap",
        help = "Where bash runs for every run and resume; `none` is unconfined and every bash call then needs approval"
    )]
    pub sandbox: SandboxChoice,
    #[arg(
        long = "ro-path",
        help = "Extra read-only path inside the sandbox (repeatable), e.g. a toolchain directory"
    )]
    pub ro_paths: Vec<PathBuf>,
    #[arg(
        long,
        help = "Allow network inside the sandbox (bash then needs approval for every call)"
    )]
    pub network: bool,
    #[arg(
        long = "allow-cmd",
        help = "Command prefix (repeatable) that unconfined bash runs without approval"
    )]
    pub allow_cmds: Vec<String>,
    #[arg(
        long = "mcp-config",
        value_name = "PATH",
        help = "MCP server config (TOML); default ~/.config/aos/mcp.toml when that file exists"
    )]
    pub mcp_config: Option<PathBuf>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn card_run_parses() {
        let cli = Cli::try_parse_from(["aos", "card", "run", "T-0075"]).unwrap();
        let Command::Card(CardArgs {
            command: CardCommand::Run(a),
        }) = cli.command
        else {
            panic!("expected card run");
        };
        assert_eq!(a.id, "T-0075");
        assert!(a.workdir.is_none() && !a.respect_tier && !a.allow_replan);
        assert_eq!(a.parallel, 1);
        assert_eq!(a.sandbox, SandboxChoice::Bwrap);
        assert_eq!(a.router, crate::solve::RouterChoice::Stats);
        assert!(a.sandbox_env.is_empty() && a.budget_usd.is_none());
        let cli = Cli::try_parse_from([
            "aos",
            "card",
            "run",
            "T-0075",
            "--workdir",
            "/repo",
            "--respect-tier",
            "--allow-replan",
            "--parallel",
            "4",
            "--judge",
            "none",
            "--router",
            "policy",
            "--sandbox",
            "none",
            "--sandbox-env",
            "CARGO_BUILD_JOBS=1",
            "--sandbox-env",
            "RUSTFLAGS=-Dwarnings",
            "--budget-usd",
            "0.50",
            "--db",
            "/tmp/e.db",
        ])
        .unwrap();
        let Command::Card(CardArgs {
            command: CardCommand::Run(a),
        }) = cli.command
        else {
            panic!("expected card run");
        };
        assert_eq!(a.workdir, Some(PathBuf::from("/repo")));
        assert!(a.respect_tier && a.allow_replan);
        assert_eq!(a.parallel, 4);
        assert_eq!(a.judge, Some(crate::solve::JudgeChoice::None));
        assert_eq!(a.router, crate::solve::RouterChoice::Policy);
        assert_eq!(a.sandbox, SandboxChoice::None);
        assert_eq!(
            a.sandbox_env,
            ["CARGO_BUILD_JOBS=1", "RUSTFLAGS=-Dwarnings"]
        );
        assert_eq!(a.budget_usd.as_deref(), Some("0.50"));
        assert_eq!(a.db, Some(PathBuf::from("/tmp/e.db")));
        assert!(Cli::try_parse_from(["aos", "card", "run"]).is_err());
        assert!(Cli::try_parse_from(["aos", "card", "run", "T-1", "--parallel", "9"]).is_err());
    }

    #[test]
    fn backlog_run_parses() {
        let cli = Cli::try_parse_from(["aos", "backlog", "run"]).unwrap();
        let Command::Backlog(BacklogArgs {
            command: BacklogCommand::Run(a),
        }) = cli.command
        else {
            panic!("expected backlog run");
        };
        assert!(a.milestone.is_none() && a.cards.is_empty() && a.max_cards.is_none());
        assert!(!a.dry_run && !a.respect_tier && !a.allow_replan);
        assert_eq!(a.parallel, 1);
        let cli = Cli::try_parse_from([
            "aos",
            "backlog",
            "run",
            "--milestone",
            "M8",
            "--cards",
            "T-0001,T-0002",
            "--max-cards",
            "3",
            "--parallel",
            "2",
            "--respect-tier",
            "--dry-run",
            "--budget-usd",
            "4",
            "--sandbox-env",
            "CARGO_BUILD_JOBS=1",
        ])
        .unwrap();
        let Command::Backlog(BacklogArgs {
            command: BacklogCommand::Run(a),
        }) = cli.command
        else {
            panic!("expected backlog run");
        };
        assert_eq!(a.milestone.as_deref(), Some("M8"));
        assert_eq!(a.cards, ["T-0001", "T-0002"]);
        assert_eq!(a.max_cards, Some(3));
        assert_eq!(a.parallel, 2);
        assert!(a.respect_tier && a.dry_run);
        assert_eq!(a.budget_usd.as_deref(), Some("4"));
        assert!(Cli::try_parse_from(["aos", "backlog", "run", "--parallel", "9"]).is_err());
    }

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
    fn solve_parses() {
        assert!(Cli::try_parse_from(["aos", "solve", "do it"]).is_err());
        let cli = Cli::try_parse_from([
            "aos",
            "solve",
            "do it",
            "--workdir",
            "/w",
            "--planner-model",
            "claude-sonnet-5-5",
            "--judge",
            "none",
        ])
        .unwrap();
        let Command::Solve(a) = cli.command else {
            panic!("expected solve");
        };
        assert_eq!(a.request, "do it");
        assert_eq!(a.planner_model.as_deref(), Some("claude-sonnet-5-5"));
        assert_eq!(a.judge, Some(crate::solve::JudgeChoice::None));
        assert_eq!(a.sandbox, SandboxChoice::Bwrap);
        assert_eq!(a.router, crate::solve::RouterChoice::Stats);
        assert!(!a.no_context);
        assert!(!a.no_librarian);
        assert!(a.allow_mcp.is_empty() && a.allow_net.is_empty());
        assert_eq!(a.parallel, 1);
        let cli = Cli::try_parse_from(["aos", "solve", "x", "--workdir", "/w", "--parallel", "8"])
            .unwrap();
        let Command::Solve(a) = cli.command else {
            panic!("expected solve");
        };
        assert_eq!(a.parallel, 8);
        for bad in ["0", "9", "x"] {
            assert!(
                Cli::try_parse_from(["aos", "solve", "x", "--workdir", "/w", "--parallel", bad])
                    .is_err(),
                "{bad}"
            );
        }
        let cli = Cli::try_parse_from([
            "aos",
            "solve",
            "x",
            "--workdir",
            "/w",
            "--allow-mcp",
            "github/search_code",
            "--allow-mcp",
            "fs/*",
            "--allow-net",
            "crates.io",
        ])
        .unwrap();
        let Command::Solve(a) = cli.command else {
            panic!("expected solve");
        };
        assert_eq!(a.allow_mcp, ["github/search_code", "fs/*"]);
        assert_eq!(a.allow_net, ["crates.io"]);
        let cli =
            Cli::try_parse_from(["aos", "solve", "x", "--workdir", "/w", "--no-context"]).unwrap();
        let Command::Solve(a) = cli.command else {
            panic!("expected solve");
        };
        assert!(a.no_context);
        let cli = Cli::try_parse_from(["aos", "solve", "x", "--workdir", "/w", "--no-librarian"])
            .unwrap();
        let Command::Solve(a) = cli.command else {
            panic!("expected solve");
        };
        assert!(a.no_librarian && !a.no_context);
        let cli =
            Cli::try_parse_from(["aos", "solve", "x", "--workdir", "/w", "--router", "policy"])
                .unwrap();
        let Command::Solve(a) = cli.command else {
            panic!("expected solve");
        };
        assert_eq!(a.router, crate::solve::RouterChoice::Policy);
        let cli =
            Cli::try_parse_from(["aos", "solve", "--follow-up", "req-1", "add a test"]).unwrap();
        let Command::Solve(a) = cli.command else {
            panic!("expected solve");
        };
        assert_eq!(a.follow_up.as_deref(), Some("req-1"));
        assert_eq!(a.request, "add a test");
        assert!(a.workdir.is_none());
        assert!(
            Cli::try_parse_from(["aos", "solve", "--follow-up", "r", "x", "--workdir", "/w"])
                .is_err()
        );
    }

    #[test]
    fn kb_parses() {
        let cli = Cli::try_parse_from(["aos", "kb", "list", "--json"]).unwrap();
        let Command::Kb(k) = cli.command else {
            panic!("expected kb");
        };
        let KbCommand::List(l) = &k.command else {
            panic!("expected list");
        };
        assert!(l.json);
        assert_eq!(k.command.target().workdir, PathBuf::from("."));
        let cli = Cli::try_parse_from([
            "aos",
            "kb",
            "search",
            "retry",
            "--limit",
            "3",
            "--workdir",
            "/w",
            "--db",
            "/d",
        ])
        .unwrap();
        let Command::Kb(k) = cli.command else {
            panic!("expected kb");
        };
        let KbCommand::Search(s) = &k.command else {
            panic!("expected search");
        };
        assert_eq!((s.query.as_str(), s.limit), ("retry", 3));
        assert_eq!(k.command.target().db, Some(PathBuf::from("/d")));
        assert!(Cli::try_parse_from(["aos", "kb", "show"]).is_err());
        assert!(Cli::try_parse_from(["aos", "kb"]).is_err());
    }

    #[test]
    fn ui_defaults() {
        let cli = Cli::try_parse_from(["aos", "ui"]).unwrap();
        let Command::Ui(a) = cli.command else {
            panic!("expected ui");
        };
        assert_eq!(a.port, 7700);
        assert_eq!(a.sandbox, SandboxChoice::Bwrap);
        assert!(a.db.is_none() && a.ro_paths.is_empty() && !a.network);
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
        assert!(r.allow_cmds.is_empty());
    }

    #[test]
    fn allow_cmd_repeats_on_run_resume_ui() {
        let cli = Cli::try_parse_from([
            "aos",
            "run",
            "t",
            "--workdir",
            "/w",
            "--allow-cmd",
            "cargo test",
            "--allow-cmd",
            "npm test",
        ])
        .unwrap();
        let Command::Run(a) = cli.command else {
            panic!("expected run");
        };
        assert_eq!(a.allow_cmds, ["cargo test", "npm test"]);
        let cli = Cli::try_parse_from(["aos", "resume", "s", "--allow-cmd", "make"]).unwrap();
        let Command::Resume(r) = cli.command else {
            panic!("expected resume");
        };
        assert_eq!(r.allow_cmds, ["make"]);
        let cli = Cli::try_parse_from(["aos", "ui", "--allow-cmd", "make"]).unwrap();
        let Command::Ui(u) = cli.command else {
            panic!("expected ui");
        };
        assert_eq!(u.allow_cmds, ["make"]);
        assert_eq!(r.sandbox, SandboxChoice::Bwrap);
    }
}
