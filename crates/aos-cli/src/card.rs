use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use aos_core::{Effort, Event, EventKind, MicroUsd, ModelChoice, RequestId, SessionId, Tier};
use aos_kernel::{SolveOutcome, SolveStatus, TaskCard, card_floor, card_graph, tier_of_model};

use crate::app::{self, AppError, Deps, RunHooks, SandboxConfig};
use crate::render::format_usd;
use crate::solve::{self, FixedPlan, JudgeChoice, RouterChoice, SolveRunOpts};

pub const DEFAULT_SANDBOX_ENV: [(&str, &str); 1] = [("CARGO_BUILD_JOBS", "2")];

pub const DEFAULT_SECTIONS: [&str; 8] = [
    "Result",
    "Changes",
    "Decisions",
    "Gotchas",
    "Context gaps",
    "Verification",
    "Follow-ups",
    "KB notes",
];

const REASON_CHARS: usize = 200;
const TAIL_LINES: usize = 30;
const TAIL_CHARS: usize = 3000;

#[derive(Debug, Clone)]
pub struct CardRunOpts {
    pub id: String,
    pub workdir: PathBuf,
    pub respect_tier: bool,
    pub allow_replan: bool,
    pub judge: JudgeChoice,
    pub router: RouterChoice,
    pub context: bool,
    pub librarian: bool,
    pub planner_model: Option<String>,
    pub request: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttemptLine {
    pub n: u32,
    pub node: String,
    pub model: String,
    pub tier: Tier,
    pub effort: Effort,
    pub advisor: bool,
    pub result: &'static str,
    pub cost: MicroUsd,
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Lessons {
    pub written: Vec<String>,
    pub updated: Vec<String>,
    pub error: Option<String>,
}

pub struct ReportInput<'a> {
    pub card: &'a TaskCard,
    pub outcome: &'a SolveOutcome,
    pub attempts: &'a [AttemptLine],
    pub routing: &'a str,
    pub replan: bool,
    pub judge: &'a str,
    pub files: &'a str,
    pub lessons: &'a Lessons,
    pub date: &'a str,
    pub template: Option<&'a str>,
}

fn bad(text: impl Into<String>) -> AppError {
    AppError::InvalidArgument(text.into())
}

fn io_err(path: &Path) -> impl Fn(std::io::Error) -> AppError + '_ {
    move |e| AppError::Io {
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

pub fn is_card_id(id: &str) -> bool {
    id.len() == 6 && id.starts_with("T-") && id[2..].chars().all(|c| c.is_ascii_digit())
}

pub fn parse_sandbox_env(values: &[String]) -> Result<Vec<(String, String)>, AppError> {
    let mut env: Vec<(String, String)> = Vec::new();
    for v in values {
        let (name, value) = v
            .split_once('=')
            .ok_or_else(|| bad(format!("--sandbox-env needs NAME=VALUE, got {v:?}")))?;
        aos_sandbox::check_env(name, value).map_err(|e| bad(format!("--sandbox-env: {e}")))?;
        env.retain(|(n, _)| n != name);
        env.push((name.to_owned(), value.to_owned()));
    }
    Ok(env)
}

pub fn with_default_env(mut env: Vec<(String, String)>) -> Vec<(String, String)> {
    for (name, value) in DEFAULT_SANDBOX_ENV {
        if !env.iter().any(|(n, _)| n == name) {
            env.push((name.to_owned(), value.to_owned()));
        }
    }
    env
}

pub fn default_workdir() -> PathBuf {
    let top = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    top.map_or_else(|| PathBuf::from("."), PathBuf::from)
}

pub fn utc_date(unix_secs: u64) -> String {
    let days = i64::try_from(unix_secs / 86_400).unwrap_or(0);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

pub(crate) fn today() -> String {
    utc_date(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
    )
}

pub fn one_line(text: &str, max: usize) -> String {
    let joined = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match joined.char_indices().nth(max) {
        Some((end, _)) => format!("{}...", &joined[..end]),
        None => joined,
    }
}

pub fn tail(text: &str, lines: usize, chars: usize) -> String {
    let all: Vec<&str> = text.lines().collect();
    let kept = all[all.len().saturating_sub(lines)..].join("\n");
    let count = kept.chars().count();
    if count <= chars {
        return kept;
    }
    kept.chars().skip(count - chars).collect()
}

fn word<T: serde::Serialize>(v: T) -> String {
    serde_json::to_value(v)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn usd_decimal(cost: MicroUsd) -> String {
    format!("{}.{:06}", cost.0 / 1_000_000, cost.0 % 1_000_000)
}

pub fn attempt_lines(
    card: &TaskCard,
    outcome: &SolveOutcome,
    events: &[Event],
) -> Vec<AttemptLine> {
    let recorded = |session: &SessionId| {
        events.iter().find_map(|e| match &e.kind {
            EventKind::AttemptRecorded {
                session: s,
                advisor,
                interrupted,
                ..
            } if s == session => Some((advisor.is_some(), *interrupted)),
            _ => None,
        })
    };
    let first = u32::try_from(card.attempts.len()).unwrap_or(u32::MAX);
    outcome
        .nodes
        .iter()
        .flat_map(|n| n.attempts.iter().map(move |a| (n.id.as_str(), a)))
        .enumerate()
        .map(|(i, (node, a))| {
            let (advisor, interrupted) = recorded(&a.session).unwrap_or((false, false));
            let result = match (a.passed, interrupted) {
                (true, _) => "pass",
                (false, true) => "blocked",
                (false, false) => "fail",
            };
            AttemptLine {
                n: first
                    .saturating_add(u32::try_from(i).unwrap_or(u32::MAX))
                    .saturating_add(1),
                node: node.to_owned(),
                model: a.model.clone(),
                tier: tier_of_model(&a.model).unwrap_or(card.tier),
                effort: a.effort.unwrap_or(card.effort),
                advisor,
                result,
                cost: a.cost,
                reason: a.reason.clone(),
            }
        })
        .collect()
}

pub fn lessons_of(events: &[Event]) -> Lessons {
    let mut l = Lessons::default();
    for e in events {
        if let EventKind::LessonsRecorded {
            written,
            updated,
            error,
            ..
        } = &e.kind
        {
            l.written.extend(written.iter().cloned());
            l.updated.extend(updated.iter().cloned());
            if error.is_some() {
                l.error.clone_from(error);
            }
        }
    }
    l
}

pub fn routing_rows(card: &TaskCard, lines: &[AttemptLine], date: &str) -> Vec<String> {
    let s = |v: &str| serde_json::Value::String(v.to_owned()).to_string();
    lines
        .iter()
        .map(|l| {
            format!(
                "{{\"id\":{},\"kind\":{},\"complexity\":{},\"tier\":{},\"effort\":{},\"advisor\":{},\"result\":{},\"attempts\":{},\"cost_usd\":{},\"date\":{},\"runner\":\"aos\"}}",
                s(&card.id),
                s(&card.kind),
                card.complexity,
                s(&word(l.tier)),
                s(&word(l.effort)),
                l.advisor,
                s(l.result),
                l.n,
                usd_decimal(l.cost),
                s(date)
            )
        })
        .collect()
}

pub fn template_sections(template: Option<&str>) -> Vec<String> {
    let found: Vec<String> = template
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.strip_prefix("## "))
        .map(|h| h.trim().to_owned())
        .filter(|h| !h.is_empty())
        .collect();
    if found.is_empty() {
        DEFAULT_SECTIONS.iter().map(|s| (*s).to_owned()).collect()
    } else {
        found
    }
}

fn rung(l: &AttemptLine) -> String {
    format!(
        "{}/{}{}",
        word(l.tier),
        word(l.effort),
        if l.advisor { "+advisor" } else { "" }
    )
}

fn section(name: &str, r: &ReportInput<'_>) -> String {
    let o = r.outcome;
    let failed: Vec<&AttemptLine> = r.attempts.iter().filter(|a| a.result != "pass").collect();
    match name {
        "Result" => {
            if o.verified {
                let by = r.attempts.last().map(rung).unwrap_or_default();
                format!(
                    "PASS-ready: AOS verified the card on {by} after {} attempt(s), total cost {} (request {}).",
                    r.attempts.len(),
                    format_usd(o.cost),
                    o.request
                )
            } else {
                let detail = o.detail.as_deref().unwrap_or("no detail");
                let head = match o.status {
                    SolveStatus::Failed => "BLOCKED: the routing ladder is exhausted",
                    SolveStatus::BudgetExceeded => "FAIL: the spend cap stopped the run",
                    SolveStatus::Cancelled => "FAIL: the run was cancelled",
                    _ => "FAIL: the run ended unverified",
                };
                format!(
                    "{head}; {} (request {}, total cost {}). The planner or the owner decides the next step.",
                    one_line(detail, 400),
                    o.request,
                    format_usd(o.cost)
                )
            }
        }
        "Changes" => {
            if r.files.trim().is_empty() {
                "none (git reports no changes)".to_owned()
            } else {
                format!("```\n{}\n```", r.files.trim_end())
            }
        }
        "Decisions" => format!(
            "- Routing: {}.\n- Re-planning: {}.\n- Judge: {}.\n- Expensive-to-reverse: none.",
            r.routing,
            if r.replan {
                "allowed (--allow-replan): an exhausted node falls back to the planner"
            } else {
                "off: the card is the plan"
            },
            r.judge
        ),
        "Gotchas" => {
            if failed.is_empty() {
                "none recorded by AOS".to_owned()
            } else {
                failed
                    .iter()
                    .map(|a| {
                        format!(
                            "- attempt {} ({}): {}",
                            a.n,
                            rung(a),
                            one_line(&a.reason, REASON_CHARS)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            }
        }
        "Context gaps" => format!(
            "not measured by AOS; the context pack of each attempt is in the `context_assembled` events of request {}.",
            o.request
        ),
        "Verification" => {
            let mut t = String::from("Verify commands of the card:\n");
            for v in &r.card.verify {
                t.push_str(&format!("- `{v}`\n"));
            }
            for a in r.attempts {
                t.push_str(&format!(
                    "\nAttempt {} on node {} ({}, {}): {}\n",
                    a.n,
                    a.node,
                    rung(a),
                    format_usd(a.cost),
                    a.result.to_uppercase()
                ));
                let out = tail(&a.reason, TAIL_LINES, TAIL_CHARS);
                if !out.trim().is_empty() {
                    t.push_str(&format!("```\n{out}\n```\n"));
                }
            }
            t.trim_end().to_owned()
        }
        "KB notes" => {
            let mut lines: Vec<String> = Vec::new();
            for id in &r.lessons.written {
                lines.push(format!(
                    "- learned kb: wrote lesson `{id}` (librarian, inferred)"
                ));
            }
            for id in &r.lessons.updated {
                lines.push(format!(
                    "- learned kb: updated lesson `{id}` (librarian, inferred)"
                ));
            }
            if let Some(e) = &r.lessons.error {
                lines.push(format!(
                    "- the librarian failed: {}",
                    one_line(e, REASON_CHARS)
                ));
            }
            if lines.is_empty() {
                "none (the librarian recorded no lessons)".to_owned()
            } else {
                lines.join("\n")
            }
        }
        _ => "none".to_owned(),
    }
}

pub fn render_report(r: &ReportInput<'_>) -> String {
    let (n, by, advisor) = match r.attempts.last() {
        Some(a) => (
            a.n.to_string(),
            format!("{}/{}", word(a.tier), word(a.effort)),
            a.advisor,
        ),
        None => (
            "0".to_owned(),
            format!("{}/{}", word(r.card.tier), word(r.card.effort)),
            false,
        ),
    };
    let mut t = format!(
        "# {}: {} — report\n\nAttempt: {n} · Tier: {by} · Advisor: {} · Date: {}\n",
        r.card.id,
        r.card.title,
        if advisor { "yes" } else { "no" },
        r.date
    );
    for name in template_sections(r.template) {
        t.push_str(&format!("\n## {name}\n{}\n", section(&name, r)));
    }
    t
}

#[derive(Debug, Clone)]
pub(crate) struct Tasks {
    root: PathBuf,
    script: Option<PathBuf>,
}

impl Tasks {
    pub(crate) fn new(root: &Path) -> Self {
        let script = root.join("scripts/task.sh");
        Self {
            root: root.to_path_buf(),
            script: script.is_file().then_some(script),
        }
    }

    pub(crate) fn card_path(&self, id: &str) -> PathBuf {
        self.root.join("tasks").join(format!("{id}.json"))
    }

    pub(crate) fn script(&self, args: &[&str]) -> Result<Option<String>, AppError> {
        let Some(script) = &self.script else {
            return Ok(None);
        };
        let out = Command::new("bash")
            .arg(script)
            .args(args)
            .current_dir(&self.root)
            .env("CLAUDE_PROJECT_DIR", &self.root)
            .stdin(Stdio::null())
            .output()
            .map_err(io_err(script))?;
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        if out.status.success() {
            Ok(Some(text))
        } else {
            Err(bad(format!(
                "scripts/task.sh {} failed: {}",
                args.first().copied().unwrap_or_default(),
                text.trim()
            )))
        }
    }

    pub(crate) fn read(&self, id: &str) -> Result<TaskCard, AppError> {
        let path = self.card_path(id);
        let text = std::fs::read_to_string(&path).map_err(io_err(&path))?;
        serde_json::from_str(&text).map_err(|e| bad(format!("{}: {e}", path.display())))
    }

    pub(crate) fn write(&self, card: &TaskCard) -> Result<(), AppError> {
        let path = self.card_path(&card.id);
        let mut text = serde_json::to_string_pretty(card)
            .map_err(|e| bad(format!("{}: {e}", path.display())))?;
        text.push('\n');
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, text).map_err(io_err(&tmp))?;
        std::fs::rename(&tmp, &path).map_err(io_err(&path))
    }

    pub(crate) fn status_of(&self, id: &str) -> Result<String, AppError> {
        let path = self.card_path(id);
        let text = std::fs::read_to_string(&path).map_err(|_| bad(format!("unknown dep {id}")))?;
        let v: serde_json::Value =
            serde_json::from_str(&text).map_err(|e| bad(format!("{}: {e}", path.display())))?;
        Ok(v.get("status")
            .and_then(|s| s.as_str())
            .unwrap_or_default()
            .to_owned())
    }

    pub(crate) fn set_status(&self, id: &str, status: &str) -> Result<(), AppError> {
        if self.script(&["set-status", id, status])?.is_some() {
            return Ok(());
        }
        let mut card = self.read(id)?;
        card.status = status.to_owned();
        self.write(&card)
    }

    pub(crate) fn done(&self, id: &str) -> Result<(), AppError> {
        let active = std::fs::read_to_string(self.root.join(".aos/active-task"))
            .map(|s| s.trim().to_owned())
            .unwrap_or_default();
        if self.script.is_some() && (active.is_empty() || active == id) {
            self.script(&["done", id]).map(|_| ())
        } else {
            self.set_status(id, "done")
        }
    }

    pub(crate) fn attempt(
        &self,
        id: &str,
        a: &AttemptLine,
        report: &str,
        date: &str,
    ) -> Result<(), AppError> {
        let reason = one_line(&a.reason, REASON_CHARS);
        let reason = match (reason.is_empty(), a.result) {
            (false, _) => reason,
            (true, "pass") => "verified".to_owned(),
            (true, _) => "no reason recorded".to_owned(),
        };
        let tier = word(a.tier);
        let effort = word(a.effort);
        let advisor = a.advisor.to_string();
        let args = [
            "attempt",
            id,
            tier.as_str(),
            effort.as_str(),
            advisor.as_str(),
            a.result,
            reason.as_str(),
            report,
        ];
        if self.script(&args)?.is_some() {
            return Ok(());
        }
        let mut card = self.read(id)?;
        card.attempts.push(aos_kernel::CardAttempt {
            n: u32::try_from(card.attempts.len())
                .unwrap_or(u32::MAX)
                .saturating_add(1),
            tier: a.tier,
            effort: a.effort,
            advisor: a.advisor,
            result: a.result.to_owned(),
            reason,
            report: Some(report.to_owned()),
            date: date.to_owned(),
        });
        self.write(&card)
    }
}

fn git(root: &Path, args: &[&str]) -> Option<String> {
    Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
}

pub(crate) fn dirty_paths(root: &Path) -> Vec<String> {
    git(root, &["status", "--porcelain=v1", "-uall"])
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.get(3..))
        .map(|p| p.rsplit(" -> ").next().unwrap_or(p).to_owned())
        .collect()
}

pub fn files_changed(root: &Path, dirty_before: &[String]) -> String {
    let Some(stat) = git(root, &["diff", "--stat", "HEAD"]) else {
        return "(not a git repository with a commit; no diff)".to_owned();
    };
    let mut t = stat.trim_end().to_owned();
    let untracked = git(root, &["ls-files", "--others", "--exclude-standard"]).unwrap_or_default();
    let untracked: Vec<&str> = untracked.lines().filter(|l| !l.is_empty()).collect();
    if !untracked.is_empty() {
        if !t.is_empty() {
            t.push('\n');
        }
        t.push_str("untracked:\n");
        for u in untracked {
            t.push_str(&format!("  {u}\n"));
        }
    }
    if !dirty_before.is_empty() {
        t.push_str(&format!(
            "\ndirty before the run (may include changes not made by AOS): {}",
            dirty_before.join(", ")
        ));
    }
    t.trim_end().to_owned()
}

pub(crate) fn routing_label(
    respect_tier: bool,
    card: &TaskCard,
    floor: Option<ModelChoice>,
) -> String {
    let hint = format!(
        "{}/{}{}",
        word(card.tier),
        word(card.effort),
        if card.advisor { "+advisor" } else { "" }
    );
    match (respect_tier, floor) {
        (true, Some(f)) => format!(
            "card tier floor {}/{}{} (from {hint}, --respect-tier)",
            word(f.tier),
            word(f.effort),
            if f.advisor.is_some() { "+advisor" } else { "" }
        ),
        (true, None) => format!("card tier {hint} requested, but no usable rung (AOS router)"),
        (false, _) => {
            format!("AOS router (card tier {hint} ignored; --respect-tier uses it as a floor)")
        }
    }
}

pub fn run_card_check(opts: &CardRunOpts) -> Result<(PathBuf, TaskCard), AppError> {
    if !is_card_id(&opts.id) {
        return Err(bad(format!(
            "card id must look like T-0001, got {:?}",
            opts.id
        )));
    }
    let root = app::canonical_workdir(&opts.workdir)?;
    let tasks = Tasks::new(&root);
    if !tasks.card_path(&opts.id).is_file() {
        return Err(bad(format!(
            "no card tasks/{}.json in {}",
            opts.id,
            root.display()
        )));
    }
    tasks.script(&["validate", &opts.id])?;
    let card = tasks.read(&opts.id)?;
    if card.id != opts.id {
        return Err(bad(format!("tasks/{}.json has id {}", opts.id, card.id)));
    }
    if card.status == "done" {
        return Err(bad(format!("card {} is already done", card.id)));
    }
    let mut undone = Vec::new();
    for dep in &card.deps {
        if tasks.status_of(dep)? != "done" {
            undone.push(dep.clone());
        }
    }
    if !undone.is_empty() {
        return Err(bad(format!(
            "card {}: deps not done: {}",
            card.id,
            undone.join(" ")
        )));
    }
    aos_kernel::card_node(&card).map_err(|e| bad(e.to_string()))?;
    Ok((root, card))
}

pub async fn run_card(
    opts: CardRunOpts,
    cfg: &SandboxConfig,
    deps: Deps,
    db: &Path,
    out: &mut (dyn Write + Send),
) -> Result<i32, AppError> {
    let (root, card) = run_card_check(&opts)?;
    let tasks = Tasks::new(&root);
    let request = opts
        .request
        .clone()
        .unwrap_or_else(|| format!("card-{}-{}", card.id, solve::new_request_id()));
    let request_id = RequestId::new(request.as_str()).map_err(|e| bad(e.to_string()))?;
    let graph = card_graph(&card, request_id.clone()).map_err(|e| bad(e.to_string()))?;
    let fixed = FixedPlan {
        graph,
        allow_replan: opts.allow_replan,
        floor: opts.respect_tier.then(|| card_floor(&card)),
        node_floors: Vec::new(),
        keep_going: false,
        shared_write: Vec::new(),
    };
    let text = aos_kernel::card_request_text(&card);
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
        parallel: 1,
    };
    let prepared =
        solve::prepare_with(run_opts, cfg, &deps, db, RunHooks::default(), Some(fixed)).await?;
    let routing = routing_label(opts.respect_tier, &card, prepared.floor);
    say(out, &format!("card {}: {}", card.id, card.title))?;
    say(out, &format!("routing: {routing}"))?;
    let previous = card.status.clone();
    let dirty_before = dirty_paths(&root);
    tasks.set_status(&card.id, "in_progress")?;
    let outcome = solve::drive(&prepared, &text, false, deps.ledger.limit().cap, db, out).await;
    let outcome = match outcome {
        Ok(o) => o,
        Err(e) => {
            let _ = tasks.set_status(&card.id, &previous);
            return Err(e);
        }
    };
    say(out, &solve::summary_line(&outcome))?;
    let session = SessionId::new(request_id.as_str()).map_err(|e| bad(e.to_string()))?;
    let events = prepared.log.read(&session, 0).await.unwrap_or_default();
    let files = files_changed(&root, &dirty_before);
    let date = today();
    let booked = book(&Booking {
        tasks: &tasks,
        root: &root,
        card: &card,
        outcome: &outcome,
        events: &events,
        routing: &routing,
        replan: prepared.replan,
        judge: &prepared.judge,
        files: &files,
        previous: &previous,
        date: &date,
    });
    say_booked(out, &card.id, &booked)?;
    if booked.problems.is_empty() {
        Ok(solve::exit_code(&outcome))
    } else {
        Ok(1)
    }
}

pub(crate) struct Booking<'a> {
    pub tasks: &'a Tasks,
    pub root: &'a Path,
    pub card: &'a TaskCard,
    pub outcome: &'a SolveOutcome,
    pub events: &'a [Event],
    pub routing: &'a str,
    pub replan: bool,
    pub judge: &'a str,
    pub files: &'a str,
    pub previous: &'a str,
    pub date: &'a str,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Booked {
    pub lines: Vec<AttemptLine>,
    pub status: Option<String>,
    pub report: Option<String>,
    pub rows: usize,
    pub problems: Vec<String>,
}

pub(crate) fn book(b: &Booking<'_>) -> Booked {
    let (tasks, card, outcome) = (b.tasks, b.card, b.outcome);
    let lines = attempt_lines(card, outcome, b.events);
    let lessons = lessons_of(b.events);
    let report_rel = format!("tasks/reports/{}.md", card.id);
    let mut booked = Booked::default();
    for l in &lines {
        if let Err(e) = tasks.attempt(&card.id, l, &report_rel, b.date) {
            booked.problems.push(e.to_string());
        }
    }
    let status = if outcome.verified {
        tasks.done(&card.id).map(|()| "done".to_owned())
    } else if outcome.status == SolveStatus::Failed {
        tasks
            .set_status(&card.id, "blocked")
            .map(|()| "blocked".to_owned())
    } else {
        tasks
            .set_status(&card.id, b.previous)
            .map(|()| b.previous.to_owned())
    };
    match status {
        Ok(s) => booked.status = Some(s),
        Err(e) => booked.problems.push(e.to_string()),
    }
    let template = std::fs::read_to_string(b.root.join("tasks/reports/_TEMPLATE.md")).ok();
    let report = render_report(&ReportInput {
        card,
        outcome,
        attempts: &lines,
        routing: b.routing,
        replan: b.replan,
        judge: b.judge,
        files: b.files,
        lessons: &lessons,
        date: b.date,
        template: template.as_deref(),
    });
    let report_path = b.root.join(&report_rel);
    let written = report_path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&report_path, report));
    match written {
        Ok(()) => booked.report = Some(report_rel.clone()),
        Err(e) => booked.problems.push(format!("{report_rel}: {e}")),
    }
    let rows = routing_rows(card, &lines, b.date);
    if !rows.is_empty() {
        match append_rows(&b.root.join("kb/routing/log.jsonl"), &rows) {
            Ok(()) => booked.rows = rows.len(),
            Err(e) => booked.problems.push(format!("kb/routing/log.jsonl: {e}")),
        }
    }
    booked.lines = lines;
    booked
}

pub(crate) fn say_booked(
    out: &mut (dyn Write + Send),
    id: &str,
    booked: &Booked,
) -> Result<(), AppError> {
    if let Some(s) = &booked.status {
        say(out, &format!("card {id}: status {s}"))?;
    }
    if let Some(r) = &booked.report {
        say(out, &format!("report: {r}"))?;
    }
    if booked.rows > 0 {
        say(
            out,
            &format!("routing log: {} row(s) appended", booked.rows),
        )?;
    }
    for p in &booked.problems {
        say(out, &format!("bookkeeping problem: {p}"))?;
    }
    Ok(())
}

fn append_rows(path: &Path, rows: &[String]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    for r in rows {
        writeln!(f, "{r}")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use aos_core::NodeId;
    use aos_kernel::{AttemptResult, NodeResult};

    fn card() -> TaskCard {
        serde_json::from_value(serde_json::json!({
            "id": "T-0042", "title": "Add the widget", "status": "todo", "milestone": "M8",
            "kind": "feature", "goal": "Add a widget.", "why": "Users need widgets.",
            "acceptance": ["it works"], "scope": {"read": [], "write": ["src/**"]},
            "deps": [], "complexity": 2, "risk": "low", "tier": "haiku", "effort": "high",
            "advisor": false, "context_budget_tokens": 20000, "kb_refs": [],
            "verify": ["cargo test"],
            "attempts": [{"n": 1, "tier": "haiku", "effort": "low", "advisor": false,
                          "result": "fail", "reason": "old", "date": "2026-12-01"}]
        }))
        .unwrap()
    }

    fn outcome() -> SolveOutcome {
        let mut o = SolveOutcome::new(RequestId::new("card-T-0042-x").unwrap());
        o.status = SolveStatus::Verified;
        o.verified = true;
        o.cost = MicroUsd(60_010);
        o.nodes.push(NodeResult {
            id: NodeId::new("T-0042").unwrap(),
            title: "Add the widget".into(),
            attempts: vec![
                AttemptResult {
                    session: SessionId::new("card-T-0042-x-T-0042-1").unwrap(),
                    model: "claude-haiku-5-5".into(),
                    effort: Some(Effort::High),
                    passed: false,
                    cost: MicroUsd(10),
                    reason: "$ cargo test (failed)\nerror: test widget failed".into(),
                },
                AttemptResult {
                    session: SessionId::new("card-T-0042-x-T-0042-2").unwrap(),
                    model: "claude-sonnet-5-5".into(),
                    effort: Some(Effort::Medium),
                    passed: true,
                    cost: MicroUsd(60_000),
                    reason: "all checks passed".into(),
                },
            ],
            passed: true,
            replaced: false,
        });
        o
    }

    #[test]
    fn attempts_continue_the_card_numbering_and_map_models_to_tiers() {
        let lines = attempt_lines(&card(), &outcome(), &[]);
        assert_eq!(lines.len(), 2);
        assert_eq!(
            (lines[0].n, lines[0].tier, lines[0].result),
            (2, Tier::Haiku, "fail")
        );
        assert_eq!(
            (lines[1].n, lines[1].tier, lines[1].result),
            (3, Tier::Sonnet, "pass")
        );
        assert_eq!(lines[1].effort, Effort::Medium);
    }

    #[test]
    fn routing_rows_keep_the_log_format() {
        let lines = attempt_lines(&card(), &outcome(), &[]);
        let rows = routing_rows(&card(), &lines, "2026-12-14");
        assert_eq!(
            rows[1],
            "{\"id\":\"T-0042\",\"kind\":\"feature\",\"complexity\":2,\"tier\":\"sonnet\",\"effort\":\"medium\",\"advisor\":false,\"result\":\"pass\",\"attempts\":3,\"cost_usd\":0.060000,\"date\":\"2026-12-14\",\"runner\":\"aos\"}"
        );
        for r in rows {
            let v: serde_json::Value = serde_json::from_str(&r).unwrap();
            for k in [
                "id",
                "kind",
                "complexity",
                "tier",
                "effort",
                "advisor",
                "result",
                "attempts",
                "cost_usd",
            ] {
                assert!(v.get(k).is_some(), "{k} in {r}");
            }
        }
    }

    #[test]
    fn report_follows_the_template_sections_and_lists_lessons() {
        let lines = attempt_lines(&card(), &outcome(), &[]);
        let lessons = Lessons {
            written: vec!["cargo-test-needs-features".into()],
            updated: vec![],
            error: None,
        };
        let template =
            "# T-NNNN\n\n## Result\n<!-- x -->\n\n## Changes\n\n## Custom\n\n## KB notes\n";
        let text = render_report(&ReportInput {
            card: &card(),
            outcome: &outcome(),
            attempts: &lines,
            routing: "AOS router",
            replan: false,
            judge: "none",
            files: " src/w.rs | 2 +-",
            lessons: &lessons,
            date: "2026-12-14",
            template: Some(template),
        });
        assert!(
            text.starts_with("# T-0042: Add the widget — report\n"),
            "{text}"
        );
        assert!(
            text.contains("Attempt: 3 · Tier: sonnet/medium · Advisor: no · Date: 2026-12-14"),
            "{text}"
        );
        let heads: Vec<&str> = text.lines().filter(|l| l.starts_with("## ")).collect();
        assert_eq!(
            heads,
            ["## Result", "## Changes", "## Custom", "## KB notes"]
        );
        assert!(text.contains("PASS-ready"), "{text}");
        assert!(text.contains("src/w.rs | 2 +-"), "{text}");
        assert!(text.contains("## Custom\nnone\n"), "{text}");
        assert!(text.contains("cargo-test-needs-features"), "{text}");
        let full = render_report(&ReportInput {
            card: &card(),
            outcome: &outcome(),
            attempts: &lines,
            routing: "AOS router",
            replan: false,
            judge: "none",
            files: "",
            lessons: &Lessons::default(),
            date: "2026-12-14",
            template: None,
        });
        for s in DEFAULT_SECTIONS {
            assert!(full.contains(&format!("\n## {s}\n")), "{s}");
        }
        assert!(full.contains("error: test widget failed"), "{full}");
        assert!(
            full.contains("none (the librarian recorded no lessons)"),
            "{full}"
        );
    }

    #[test]
    fn sandbox_env_parses_dedups_refuses_secrets_and_defaults_cargo_jobs() {
        let env = parse_sandbox_env(&["A=1".into(), "B=x=y".into(), "A=2".into()]).unwrap();
        assert_eq!(
            env,
            [
                ("B".to_owned(), "x=y".to_owned()),
                ("A".to_owned(), "2".to_owned())
            ]
        );
        for bad in [
            "ANTHROPIC_API_KEY=x",
            "GH_TOKEN=x",
            "JEV_URL=x",
            "AOS_GATEWAY_URL=x",
            "NOEQ",
        ] {
            assert!(parse_sandbox_env(&[bad.into()]).is_err(), "{bad}");
        }
        assert_eq!(
            with_default_env(vec![]),
            [("CARGO_BUILD_JOBS".to_owned(), "2".to_owned())]
        );
        assert_eq!(
            with_default_env(vec![("CARGO_BUILD_JOBS".into(), "4".into())]),
            [("CARGO_BUILD_JOBS".to_owned(), "4".to_owned())]
        );
    }

    #[test]
    fn utc_dates_and_text_helpers() {
        assert_eq!(utc_date(0), "1970-01-01");
        assert_eq!(utc_date(951_782_400), "2000-02-29");
        assert_eq!(utc_date(1_797_206_400), "2026-12-14");
        assert_eq!(one_line("a\n b  c", 10), "a b c");
        assert_eq!(one_line("abcdef", 3), "abc...");
        assert_eq!(tail("1\n2\n3", 2, 100), "2\n3");
        assert!(is_card_id("T-0001") && !is_card_id("T-01") && !is_card_id("X-0001"));
    }
}
