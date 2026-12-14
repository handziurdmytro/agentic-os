use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aos_core::{
    Capability, CapabilitySet, Event, MicroUsd, ModelChoice, NodeId, RequestId, SessionId,
};
use aos_kernel::{
    BOOKKEEPING_WRITE, Backlog, BacklogFilter, NodeResult, Progress, SolveOutcome, SolveStatus,
    TaskCard, backlog_graph, backlog_request_text, card_floor, lane_write, scopes_may_overlap,
    select_backlog,
};

use crate::app::{self, AppError, Deps, RunHooks, SandboxConfig};
use crate::card::{self, Booked, Booking, Tasks};
use crate::render::format_usd;
use crate::solve::{self, FixedPlan, JudgeChoice, RouterChoice, SolveRunOpts};

#[derive(Debug, Clone)]
pub struct BacklogRunOpts {
    pub workdir: PathBuf,
    pub filter: BacklogFilter,
    pub parallel: usize,
    pub respect_tier: bool,
    pub allow_replan: bool,
    pub dry_run: bool,
    pub judge: JudgeChoice,
    pub router: RouterChoice,
    pub context: bool,
    pub librarian: bool,
    pub planner_model: Option<String>,
    pub request: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardLine {
    pub id: String,
    pub status: String,
    pub attempts: usize,
    pub cost: MicroUsd,
    pub note: String,
}

fn bad(text: impl Into<String>) -> AppError {
    AppError::InvalidArgument(text.into())
}

fn say(out: &mut (dyn Write + Send), line: &str) -> Result<(), AppError> {
    writeln!(out, "{line}").map_err(|e| AppError::Io {
        path: PathBuf::from("<output>"),
        kind: e.kind(),
    })
}

fn word<T: serde::Serialize>(v: T) -> String {
    serde_json::to_value(v)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn rung(c: &ModelChoice) -> String {
    format!(
        "{}/{}{}",
        word(c.tier),
        word(c.effort),
        if c.advisor.is_some() { "+advisor" } else { "" }
    )
}

pub fn read_cards(root: &Path) -> Result<Vec<TaskCard>, AppError> {
    let dir = root.join("tasks");
    let entries = std::fs::read_dir(&dir).map_err(|e| AppError::Io {
        path: dir.clone(),
        kind: e.kind(),
    })?;
    let mut ids: Vec<String> = entries
        .flatten()
        .filter_map(|e| e.file_name().to_str().map(str::to_owned))
        .filter_map(|n| n.strip_suffix(".json").map(str::to_owned))
        .filter(|id| card::is_card_id(id))
        .collect();
    ids.sort();
    let tasks = Tasks::new(root);
    let mut cards = Vec::with_capacity(ids.len());
    for id in ids {
        let c = tasks.read(&id)?;
        if c.id != id {
            return Err(bad(format!("tasks/{id}.json has id {}", c.id)));
        }
        cards.push(c);
    }
    Ok(cards)
}

pub fn load_backlog(opts: &BacklogRunOpts) -> Result<(PathBuf, Backlog), AppError> {
    let root = app::canonical_workdir(&opts.workdir)?;
    let cards = read_cards(&root)?;
    let backlog = select_backlog(&cards, &opts.filter).map_err(|e| bad(e.to_string()))?;
    if !backlog.order.is_empty() {
        let mut args = vec!["validate"];
        args.extend(backlog.ids());
        Tasks::new(&root).script(&args)?;
    }
    backlog_graph(
        &backlog,
        RequestId::new("backlog-check").map_err(|e| bad(e.to_string()))?,
    )
    .map_err(|e| bad(e.to_string()))?;
    Ok((root, backlog))
}

fn shared_write() -> Vec<String> {
    BOOKKEEPING_WRITE.iter().map(|s| (*s).to_owned()).collect()
}

pub fn plan_lines(
    backlog: &Backlog,
    parallel: usize,
    respect_tier: bool,
    floors: &BTreeMap<NodeId, Option<ModelChoice>>,
) -> Vec<String> {
    let mut lines = vec![format!(
        "backlog: {} card(s), parallel {parallel}, routing {}",
        backlog.order.len(),
        if respect_tier {
            "AOS router with each card's tier as a floor (--respect-tier)"
        } else {
            "AOS router (card tiers ignored)"
        }
    )];
    for (i, c) in backlog.order.iter().enumerate() {
        let deps = backlog.deps_inside(c);
        let deps = if deps.is_empty() {
            "-".to_owned()
        } else {
            deps.join(",")
        };
        let floor = if respect_tier {
            let resolved = NodeId::new(c.id.as_str())
                .ok()
                .and_then(|id| floors.get(&id).copied());
            match resolved {
                Some(Some(f)) => format!(" floor {}", rung(&f)),
                Some(None) => " floor none (no usable rung)".to_owned(),
                None => format!(" floor {} (card tier)", rung(&card_floor(c))),
            }
        } else {
            String::new()
        };
        lines.push(format!(
            "  {}. {} c{} deps {deps}{floor}: {}",
            i + 1,
            c.id,
            c.complexity,
            c.title
        ));
    }
    let shared = shared_write();
    let by_id: BTreeMap<&str, &TaskCard> =
        backlog.order.iter().map(|c| (c.id.as_str(), c)).collect();
    for (i, wave) in backlog.waves().iter().enumerate() {
        lines.push(format!("wave {}: {}", i + 1, wave.join(" ")));
        if parallel < 2 {
            continue;
        }
        let write = |id: &str| -> Vec<String> {
            by_id
                .get(id)
                .and_then(|c| aos_kernel::card_node(c).ok())
                .map(|n| lane_write(&n.scope.write, &shared))
                .unwrap_or_default()
        };
        for (a, x) in wave.iter().enumerate() {
            for y in &wave[a + 1..] {
                if scopes_may_overlap(&write(x), &write(y)) {
                    lines.push(format!(
                        "  {x} and {y} write overlapping paths: one at a time"
                    ));
                }
            }
        }
    }
    for s in &backlog.skipped {
        lines.push(format!("skipped {}: {}", s.id, s.reason));
    }
    lines
}

fn card_outcome(
    request: &RequestId,
    node: &NodeResult,
    status: SolveStatus,
    detail: Option<String>,
) -> SolveOutcome {
    let mut o = SolveOutcome::new(request.clone());
    o.status = status;
    o.verified = status == SolveStatus::Verified && node.passed;
    o.cost = node
        .attempts
        .iter()
        .fold(MicroUsd(0), |c, a| c.saturating_add(a.cost));
    o.detail = detail;
    o.nodes = vec![node.clone()];
    o
}

fn ended_outcome(request: &RequestId, node: &NodeResult) -> SolveOutcome {
    if node.passed {
        return card_outcome(request, node, SolveStatus::Verified, None);
    }
    let reason = node
        .attempts
        .last()
        .map(|a| a.reason.clone())
        .unwrap_or_default();
    card_outcome(
        request,
        node,
        SolveStatus::Failed,
        Some(format!(
            "node {} failed and re-planning is off: {reason}",
            node.id
        )),
    )
}

pub fn files_in_scope(root: &Path, card: &TaskCard, dirty_before: &[String]) -> String {
    let scope = CapabilitySet(
        card.scope
            .write
            .iter()
            .map(|g| Capability::Write { glob: g.clone() })
            .collect(),
    );
    let lines: Vec<String> = card::dirty_paths(root)
        .into_iter()
        .filter(|p| scope.restricts_writes() && scope.allows_write(p))
        .map(|p| {
            if dirty_before.contains(&p) {
                format!("{p} (dirty before the run)")
            } else {
                p
            }
        })
        .collect();
    if lines.is_empty() {
        String::new()
    } else {
        format!(
            "workdir paths in the card's write scope:\n{}",
            lines.join("\n")
        )
    }
}

struct BookJob {
    tasks: Tasks,
    root: PathBuf,
    card: TaskCard,
    outcome: SolveOutcome,
    events: Vec<Event>,
    routing: String,
    replan: bool,
    judge: String,
    dirty_before: Vec<String>,
}

fn run_book(j: &BookJob) -> Booked {
    let files = files_in_scope(&j.root, &j.card, &j.dirty_before);
    let date = card::today();
    card::book(&Booking {
        tasks: &j.tasks,
        root: &j.root,
        card: &j.card,
        outcome: &j.outcome,
        events: &j.events,
        routing: &j.routing,
        replan: j.replan,
        judge: &j.judge,
        files: &files,
        previous: "todo",
        date: &date,
    })
}

async fn book_async(job: BookJob) -> Booked {
    tokio::task::spawn_blocking(move || run_book(&job))
        .await
        .unwrap_or_else(|e| Booked {
            problems: vec![format!("bookkeeping task failed: {e}")],
            ..Booked::default()
        })
}

enum Msg {
    Started(String),
    Ended(NodeResult),
}

struct Ctx {
    tasks: Tasks,
    root: PathBuf,
    request: RequestId,
    cards: BTreeMap<String, TaskCard>,
    routing: BTreeMap<String, String>,
    replan: bool,
    judge: String,
    dirty_before: Vec<String>,
    log: Arc<dyn aos_store::EventStore>,
}

impl Ctx {
    async fn events_of(&self, id: &str) -> Vec<Event> {
        let Ok(session) = SessionId::new(self.request.as_str()) else {
            return Vec::new();
        };
        self.log
            .read(&session, 0)
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|e| e.node.as_ref().is_some_and(|n| n.as_str() == id))
            .collect()
    }

    async fn book(&self, id: &str, outcome: SolveOutcome) -> Option<Booked> {
        let card = self.cards.get(id)?.clone();
        let job = BookJob {
            tasks: self.tasks.clone(),
            root: self.root.clone(),
            card,
            outcome,
            events: self.events_of(id).await,
            routing: self.routing.get(id).cloned().unwrap_or_default(),
            replan: self.replan,
            judge: self.judge.clone(),
            dirty_before: self.dirty_before.clone(),
        };
        Some(book_async(job).await)
    }
}

#[derive(Default)]
struct Ledger {
    started: BTreeSet<String>,
    booked: BTreeMap<String, Booked>,
    problems: Vec<String>,
}

async fn consume(ctx: &Ctx, mut rx: tokio::sync::mpsc::UnboundedReceiver<Msg>) -> Ledger {
    let mut l = Ledger::default();
    while let Some(msg) = rx.recv().await {
        match msg {
            Msg::Started(id) => {
                let tasks = ctx.tasks.clone();
                let key = id.clone();
                let set = tokio::task::spawn_blocking(move || {
                    tasks
                        .set_status(&key, "in_progress")
                        .map_err(|e| e.to_string())
                })
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| r);
                if let Err(e) = set {
                    l.problems.push(format!("{id}: {e}"));
                }
                l.started.insert(id);
            }
            Msg::Ended(node) => {
                let id = node.id.as_str().to_owned();
                let outcome = ended_outcome(&ctx.request, &node);
                if let Some(b) = ctx.book(&id, outcome).await {
                    l.booked.insert(id, b);
                }
            }
        }
    }
    l
}

fn routing_of(
    card: &TaskCard,
    respect_tier: bool,
    floors: &BTreeMap<NodeId, Option<ModelChoice>>,
) -> String {
    let floor = NodeId::new(card.id.as_str())
        .ok()
        .and_then(|id| floors.get(&id).copied())
        .flatten();
    card::routing_label(respect_tier, card, floor)
}

pub fn summary_lines(rows: &[CardLine], total: MicroUsd) -> Vec<String> {
    let mut lines = vec![format!(
        "{:<8} {:<12} {:>8} {:>12}  note",
        "card", "status", "attempts", "cost"
    )];
    for r in rows {
        lines.push(
            format!(
                "{:<8} {:<12} {:>8} {:>12}  {}",
                r.id,
                r.status,
                r.attempts,
                format_usd(r.cost),
                r.note
            )
            .trim_end()
            .to_owned(),
        );
    }
    let count = |s: &str| rows.iter().filter(|r| r.status == s).count();
    lines.push(format!(
        "total: {} card(s), done {}, blocked {}, todo {}, request cost {}",
        rows.len(),
        count("done"),
        count("blocked"),
        count("todo"),
        format_usd(total)
    ));
    lines
}

pub fn dry_run(opts: &BacklogRunOpts, out: &mut (dyn Write + Send)) -> Result<i32, AppError> {
    let parallel = solve::check_parallel(opts.parallel)?;
    let (_, backlog) = load_backlog(opts)?;
    for l in plan_lines(&backlog, parallel, opts.respect_tier, &BTreeMap::new()) {
        say(out, &l)?;
    }
    say(out, "dry run: no model calls, no file changes")?;
    Ok(0)
}

pub async fn run_backlog(
    opts: BacklogRunOpts,
    cfg: &SandboxConfig,
    deps: Deps,
    db: &Path,
    out: &mut (dyn Write + Send),
) -> Result<i32, AppError> {
    if opts.dry_run {
        return dry_run(&opts, out);
    }
    let parallel = solve::check_parallel(opts.parallel)?;
    let (root, backlog) = load_backlog(&opts)?;
    if backlog.order.is_empty() {
        for l in plan_lines(&backlog, parallel, opts.respect_tier, &BTreeMap::new()) {
            say(out, &l)?;
        }
        say(out, "nothing to run")?;
        return Ok(0);
    }
    let request = opts
        .request
        .clone()
        .unwrap_or_else(|| format!("backlog-{}", solve::new_request_id()));
    let request_id = RequestId::new(request.as_str()).map_err(|e| bad(e.to_string()))?;
    let graph = backlog_graph(&backlog, request_id.clone()).map_err(|e| bad(e.to_string()))?;
    let mut node_floors = Vec::new();
    if opts.respect_tier {
        for c in &backlog.order {
            let id = NodeId::new(c.id.as_str()).map_err(|e| bad(e.to_string()))?;
            node_floors.push((id, card_floor(c)));
        }
    }
    let fixed = FixedPlan {
        graph,
        allow_replan: opts.allow_replan,
        floor: None,
        node_floors,
        keep_going: true,
        shared_write: shared_write(),
    };
    let text = backlog_request_text(&backlog);
    let run_opts = SolveRunOpts {
        text: text.clone(),
        workdir: root.clone(),
        planner_model: opts.planner_model.clone(),
        request: Some(request),
        judge: opts.judge,
        router: opts.router,
        follow_up: false,
        context: opts.context,
        librarian: opts.librarian,
        granted: Default::default(),
        parallel,
    };
    let prepared =
        solve::prepare_with(run_opts, cfg, &deps, db, RunHooks::default(), Some(fixed)).await?;
    for l in plan_lines(&backlog, parallel, opts.respect_tier, &prepared.node_floors) {
        say(out, &l)?;
    }
    let ctx = Ctx {
        tasks: Tasks::new(&root),
        root: root.clone(),
        request: request_id.clone(),
        cards: backlog
            .order
            .iter()
            .map(|c| (c.id.clone(), c.clone()))
            .collect(),
        routing: backlog
            .order
            .iter()
            .map(|c| {
                (
                    c.id.clone(),
                    routing_of(c, opts.respect_tier, &prepared.node_floors),
                )
            })
            .collect(),
        replan: prepared.replan,
        judge: prepared.judge.clone(),
        dirty_before: card::dirty_paths(&root),
        log: prepared.log.clone(),
    };
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Msg>();
    let selected: BTreeSet<String> = ctx.cards.keys().cloned().collect();
    let cap = deps.ledger.limit().cap;
    let solve = async {
        let seen: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
        let observer = |p: Progress<'_>| match p {
            Progress::Event(ev) => {
                let Some(node) = ev.node.as_ref().map(|n| n.as_str().to_owned()) else {
                    return;
                };
                if !selected.contains(&node) {
                    return;
                }
                let fresh = seen
                    .lock()
                    .map(|mut s| s.insert(node.clone()))
                    .unwrap_or(false);
                if fresh {
                    let _ = tx.send(Msg::Started(node));
                }
            }
            Progress::NodeEnded(n) => {
                if selected.contains(n.id.as_str()) {
                    let _ = tx.send(Msg::Ended(n.clone()));
                }
            }
            Progress::Outcome(_) => {}
        };
        let r = solve::drive_with(&prepared, &text, false, cap, db, out, &observer).await;
        drop(tx);
        r
    };
    let (outcome, mut ledger) = tokio::join!(solve, consume(&ctx, rx));
    let outcome = match outcome {
        Ok(o) => o,
        Err(e) => {
            for id in ledger
                .started
                .difference(&ledger.booked.keys().cloned().collect())
            {
                let _ = ctx.tasks.set_status(id, "todo");
            }
            return Err(e);
        }
    };
    say(out, &solve::summary_line(&outcome))?;
    let mut rows: Vec<CardLine> = Vec::new();
    for c in &backlog.order {
        let node = outcome
            .nodes
            .iter()
            .rev()
            .find(|n| n.id.as_str() == c.id)
            .cloned();
        let tried = node.as_ref().is_some_and(|n| !n.attempts.is_empty());
        if !ledger.booked.contains_key(&c.id) && (tried || ledger.started.contains(&c.id)) {
            let node = match node.clone() {
                Some(n) => n,
                None => NodeResult {
                    id: NodeId::new(c.id.as_str()).map_err(|e| bad(e.to_string()))?,
                    title: c.title.clone(),
                    attempts: Vec::new(),
                    passed: false,
                    replaced: false,
                },
            };
            let o = card_outcome(&request_id, &node, outcome.status, outcome.detail.clone());
            if let Some(b) = ctx.book(&c.id, o).await {
                ledger.booked.insert(c.id.clone(), b);
            }
        }
        let attempts = node.as_ref().map_or(0, |n| n.attempts.len());
        let cost = node.as_ref().map_or(MicroUsd(0), |n| {
            n.attempts
                .iter()
                .fold(MicroUsd(0), |s, a| s.saturating_add(a.cost))
        });
        let row = match ledger.booked.get(&c.id) {
            Some(b) => CardLine {
                id: c.id.clone(),
                status: b.status.clone().unwrap_or_else(|| "?".to_owned()),
                attempts,
                cost,
                note: b.report.clone().unwrap_or_default(),
            },
            None => {
                let waiting: Vec<String> = backlog
                    .deps_inside(c)
                    .into_iter()
                    .filter(|d| {
                        ledger
                            .booked
                            .get(d)
                            .is_none_or(|b| b.status.as_deref() != Some("done"))
                    })
                    .collect();
                let note = if waiting.is_empty() {
                    "not run".to_owned()
                } else {
                    format!("skipped: dep {} not done", waiting.join(","))
                };
                CardLine {
                    id: c.id.clone(),
                    status: "todo".to_owned(),
                    attempts,
                    cost,
                    note,
                }
            }
        };
        rows.push(row);
    }
    for c in &backlog.order {
        if let Some(b) = ledger.booked.get(&c.id) {
            card::say_booked(out, &c.id, b)?;
        }
    }
    for p in &ledger.problems {
        say(out, &format!("bookkeeping problem: {p}"))?;
    }
    for l in summary_lines(&rows, outcome.cost) {
        say(out, &l)?;
    }
    for s in &backlog.skipped {
        say(out, &format!("skipped {}: {}", s.id, s.reason))?;
    }
    let problems =
        !ledger.problems.is_empty() || ledger.booked.values().any(|b| !b.problems.is_empty());
    let all_done = rows.iter().all(|r| r.status == "done");
    Ok(match outcome.status {
        SolveStatus::BudgetExceeded => 3,
        SolveStatus::Cancelled => 130,
        _ if all_done && !problems => 0,
        _ => 1,
    })
}
