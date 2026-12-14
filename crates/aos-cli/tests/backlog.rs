#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use aos_cli::app::{AppError, Deps, SandboxConfig};
use aos_cli::approve::TerminalApprover;
use aos_cli::args::SandboxChoice;
use aos_cli::backlog::{BacklogRunOpts, run_backlog};
use aos_cli::card::with_default_env;
use aos_cli::solve::{JudgeChoice, RouterChoice};
use aos_core::{BoxFuture, MicroUsd, ModelRef, ProviderId};
use aos_kernel::{BOOKKEEPING_WRITE, BacklogFilter, card_node, lane_write, scopes_may_overlap};
use aos_model::fake::FakeProvider;
use aos_model::{
    ChatRequest, ChatResponse, Cost, ModelCapabilities, ModelProvider, Part, SpendLedger,
    SpendLimit, StopReason, Usage,
};
use serde_json::{Value, json};

fn caps() -> ModelCapabilities {
    ModelCapabilities {
        context_window: 200_000,
        max_output: 64_000,
        tool_use: true,
        effort: true,
        prompt_cache: true,
        advisor: false,
        structured_output: true,
        exact_token_count: false,
    }
}

fn fake() -> Arc<FakeProvider> {
    let mut f = FakeProvider::new(ProviderId::new("anthropic").unwrap(), 0);
    for m in [
        "claude-haiku-5-5",
        "claude-sonnet-5-5",
        "claude-opus-5-5",
        "claude-fable-5-2",
    ] {
        f = f.with_model(m, caps());
    }
    Arc::new(f)
}

fn reply(f: &FakeProvider, cost: u64) {
    f.push(Ok(ChatResponse {
        model: ModelRef::new(ProviderId::new("anthropic").unwrap(), "claude-opus-5-5").unwrap(),
        parts: vec![Part::Text {
            text: "done".into(),
        }],
        stop: StopReason::EndTurn,
        usage: Usage::default(),
        cost: Cost::Priced(MicroUsd(cost)),
    }));
}

struct Metered {
    inner: Arc<FakeProvider>,
    ledger: Arc<SpendLedger>,
}

impl ModelProvider for Metered {
    fn provider(&self) -> &ProviderId {
        self.inner.provider()
    }

    fn capabilities(&self, model: &str) -> Option<ModelCapabilities> {
        self.inner.capabilities(model)
    }

    fn send(&self, request: ChatRequest) -> BoxFuture<'_, aos_model::Result<ChatResponse>> {
        Box::pin(async move {
            let reservation = self.ledger.reserve(MicroUsd(1_000))?;
            let resp = self.inner.send(request).await?;
            let actual = match resp.cost {
                Cost::Priced(c) => c,
                _ => MicroUsd(0),
            };
            reservation.settle(actual);
            Ok(resp)
        })
    }

    fn count_tokens(&self, request: ChatRequest) -> BoxFuture<'_, aos_model::Result<u64>> {
        self.inner.count_tokens(request)
    }

    fn worst_case_cost(
        &self,
        model: &str,
        input_tokens: u64,
        max_output_tokens: u32,
        advisor: Option<&str>,
    ) -> Option<MicroUsd> {
        self.inner
            .worst_case_cost(model, input_tokens, max_output_tokens, advisor)
    }
}

fn source_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn card(id: &str, milestone: &str, deps: &[&str], write: &[&str], verify: &[&str]) -> Value {
    json!({
        "id": id, "title": format!("Card {id} under test"), "status": "todo",
        "milestone": milestone, "kind": "docs", "goal": "Write the generated file.",
        "why": "The backlog test needs a card.", "acceptance": ["the verify commands pass"],
        "scope": {"read": [], "write": write}, "deps": deps,
        "complexity": 1, "risk": "low", "tier": "sonnet", "effort": "medium",
        "advisor": false, "context_budget_tokens": 20000, "kb_refs": [],
        "verify": verify, "attempts": []
    })
}

fn with_status(mut c: Value, status: &str) -> Value {
    c["status"] = json!(status);
    c
}

fn git_out(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap()
}

struct Repo {
    dir: tempfile::TempDir,
    state: tempfile::TempDir,
}

impl Repo {
    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
    }

    fn card(&self, id: &str) -> Value {
        let text = std::fs::read_to_string(self.root().join(format!("tasks/{id}.json"))).unwrap();
        serde_json::from_str(&text).unwrap()
    }

    fn read(&self, rel: &str) -> String {
        std::fs::read_to_string(self.root().join(rel)).unwrap_or_default()
    }

    fn status(&self) -> String {
        git_out(&self.root(), &["status", "--porcelain", "-uall"])
    }
}

fn have_jq() -> bool {
    Command::new("jq")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

fn repo(cards: &[Value], with_script: bool) -> Repo {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("tasks/reports")).unwrap();
    std::fs::create_dir_all(root.join("kb/routing")).unwrap();
    for c in cards {
        let id = c["id"].as_str().unwrap();
        let text = serde_json::to_string_pretty(c).unwrap() + "\n";
        std::fs::write(root.join(format!("tasks/{id}.json")), text).unwrap();
    }
    let src = source_root();
    std::fs::copy(
        src.join("tasks/reports/_TEMPLATE.md"),
        root.join("tasks/reports/_TEMPLATE.md"),
    )
    .unwrap();
    std::fs::write(
        root.join("kb/routing/log.jsonl"),
        "{\"id\":\"T-0900\",\"kind\":\"docs\",\"complexity\":1,\"tier\":\"haiku\",\"effort\":\"low\",\"advisor\":false,\"result\":\"pass\",\"attempts\":1,\"cost_usd\":null,\"date\":\"2026-12-01\"}\n",
    )
    .unwrap();
    std::fs::write(
        root.join("check.sh"),
        "[ \"$CARGO_BUILD_JOBS\" = 2 ] && touch built.txt\n",
    )
    .unwrap();
    std::fs::write(
        root.join("barrier.sh"),
        "touch \"$1/$2\"\ni=0\nwhile [ ! -f \"$1/$3\" ]; do\n  i=$((i+1))\n  [ \"$i\" -gt 150 ] && exit 1\n  sleep 0.1\ndone\n",
    )
    .unwrap();
    if with_script {
        for rel in [
            "scripts/task.sh",
            "scripts/lib/card.jq",
            ".claude/hooks/lib.sh",
        ] {
            let to = root.join(rel);
            std::fs::create_dir_all(to.parent().unwrap()).unwrap();
            std::fs::copy(src.join(rel), &to).unwrap();
        }
    }
    git_out(root, &["init", "-q", "-b", "main"]);
    git_out(root, &["add", "-A"]);
    git_out(
        root,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "commit",
            "-q",
            "-m",
            "init",
        ],
    );
    Repo {
        dir,
        state: tempfile::tempdir().unwrap(),
    }
}

fn ledger(cap: u64) -> Arc<SpendLedger> {
    Arc::new(SpendLedger::new(SpendLimit {
        cap: MicroUsd(cap),
        max_requests_per_minute: 1_000,
    }))
}

fn deps(provider: Arc<dyn ModelProvider>, ledger: Arc<SpendLedger>) -> Deps {
    Deps {
        provider,
        ledger,
        approver: Arc::new(TerminalApprover::new(
            Box::new(std::io::empty()),
            Box::new(std::io::sink()),
            false,
        )),
    }
}

fn opts(r: &Repo) -> BacklogRunOpts {
    BacklogRunOpts {
        workdir: r.root(),
        filter: BacklogFilter::default(),
        parallel: 1,
        respect_tier: false,
        allow_replan: false,
        dry_run: false,
        judge: JudgeChoice::None,
        router: RouterChoice::Policy,
        context: false,
        librarian: false,
        planner_model: None,
        request: Some("backlog-test".into()),
    }
}

fn cfg() -> SandboxConfig {
    SandboxConfig {
        allow_cmds: vec!["sh check.sh".into(), "sh barrier.sh".into(), "false".into()],
        env: with_default_env(vec![]),
        ..SandboxConfig::new(SandboxChoice::None)
    }
}

async fn run(r: &Repo, d: Deps, o: BacklogRunOpts) -> (Result<i32, AppError>, String) {
    let mut out = Vec::new();
    let code = run_backlog(o, &cfg(), d, &r.state.path().join("events.db"), &mut out).await;
    (code, String::from_utf8(out).unwrap())
}

fn attempts(c: &Value) -> usize {
    c["attempts"].as_array().map_or(0, Vec::len)
}

#[tokio::test]
async fn dry_run_prints_the_graph_and_skipped_cards_without_calls_or_changes() {
    let r = repo(
        &[
            with_status(card("T-0001", "M8", &[], &["a.txt"], &["true"]), "done"),
            card("T-0002", "M8", &["T-0001"], &["b.txt"], &["true"]),
            card("T-0003", "M8", &["T-0002"], &["c.txt"], &["true"]),
            card("T-0004", "M8", &[], &["b.txt"], &["true"]),
            card("T-0005", "M9", &[], &["d.txt"], &["true"]),
            card("T-0006", "M8", &["T-0005"], &["e.txt"], &["true"]),
        ],
        have_jq(),
    );
    let f = fake();
    let mut o = opts(&r);
    o.dry_run = true;
    o.parallel = 2;
    o.respect_tier = true;
    o.filter.milestone = Some("M8".into());
    let (code, out) = run(&r, deps(f.clone(), ledger(5_000_000)), o).await;
    assert_eq!(code.unwrap(), 0, "{out}");
    assert!(f.requests().is_empty());
    assert!(r.status().is_empty(), "{}", r.status());
    assert!(
        out.contains("backlog: 3 card(s), parallel 2, routing AOS router with each card's tier"),
        "{out}"
    );
    assert!(
        out.contains("1. T-0002 c1 deps - floor sonnet/medium (card tier): Card T-0002"),
        "{out}"
    );
    assert!(out.contains("2. T-0003 c1 deps T-0002"), "{out}");
    assert!(out.contains("wave 1: T-0002 T-0004\n"), "{out}");
    assert!(
        out.contains("T-0002 and T-0004 write overlapping paths: one at a time"),
        "{out}"
    );
    assert!(out.contains("wave 2: T-0003\n"), "{out}");
    assert!(
        out.contains("skipped T-0006: dep T-0005 is todo and not selected"),
        "{out}"
    );
    assert!(
        out.contains("dry run: no model calls, no file changes"),
        "{out}"
    );
    let mut o = opts(&r);
    o.dry_run = true;
    o.filter.cards = vec!["T-0003".into(), "T-0004".into()];
    o.filter.max_cards = Some(1);
    let (code, out) = run(&r, deps(f.clone(), ledger(5_000_000)), o).await;
    assert_eq!(code.unwrap(), 0, "{out}");
    assert!(out.contains("backlog: 1 card(s)"), "{out}");
    assert!(out.contains("1. T-0004"), "{out}");
    assert!(
        out.contains("skipped T-0003: dep T-0002 is todo and not selected"),
        "{out}"
    );
    assert!(r.status().is_empty(), "{}", r.status());
}

#[tokio::test]
async fn cycles_and_unknown_deps_fail_before_any_model_call() {
    let r = repo(
        &[
            card("T-0001", "M8", &["T-0002"], &["a.txt"], &["true"]),
            card("T-0002", "M8", &["T-0001"], &["b.txt"], &["true"]),
        ],
        false,
    );
    let f = fake();
    let (code, out) = run(&r, deps(f.clone(), ledger(5_000_000)), opts(&r)).await;
    let err = code.unwrap_err();
    assert!(
        err.to_string()
            .contains("dependency cycle among: T-0001 T-0002"),
        "{err}"
    );
    assert_eq!(err.exit_code(), 2);
    assert!(out.is_empty(), "{out}");
    let r = repo(
        &[card("T-0001", "M8", &["T-0077"], &["a.txt"], &["true"])],
        false,
    );
    let (code, _) = run(&r, deps(f.clone(), ledger(5_000_000)), opts(&r)).await;
    assert!(code.unwrap_err().to_string().contains("unknown dep T-0077"));
    assert!(f.requests().is_empty());
    assert!(r.status().is_empty(), "{}", r.status());
}

#[tokio::test]
async fn a_blocked_card_skips_its_dependant_while_an_independent_card_is_done() {
    let script = have_jq();
    let r = repo(
        &[
            card("T-0001", "M8", &[], &["a.txt"], &["false"]),
            card("T-0002", "M8", &["T-0001"], &["b.txt"], &["true"]),
            card("T-0003", "M8", &[], &["built.txt"], &["sh check.sh"]),
        ],
        script,
    );
    let f = fake();
    for cost in [100, 200, 300, 1_500] {
        reply(&f, cost);
    }
    let (code, out) = run(&r, deps(f.clone(), ledger(5_000_000)), opts(&r)).await;
    assert_eq!(code.unwrap(), 1, "{out}");
    assert_eq!(
        f.requests().len(),
        4,
        "three for T-0001, one for T-0003: {out}"
    );
    let blocked = r.card("T-0001");
    assert_eq!(blocked["status"], "blocked");
    assert_eq!(attempts(&blocked), 3);
    assert!(
        blocked["attempts"]
            .as_array()
            .unwrap()
            .iter()
            .all(|a| a["result"] == "fail" && a["report"] == "tasks/reports/T-0001.md")
    );
    let skipped = r.card("T-0002");
    assert_eq!(skipped["status"], "todo");
    assert_eq!(attempts(&skipped), 0);
    assert!(r.read("tasks/reports/T-0002.md").is_empty());
    let done = r.card("T-0003");
    assert_eq!(done["status"], "done");
    assert_eq!(attempts(&done), 1);
    assert_eq!(done["attempts"][0]["n"], 1);
    assert_eq!(done["attempts"][0]["result"], "pass");
    let report = r.read("tasks/reports/T-0001.md");
    assert!(report.contains("BLOCKED"), "{report}");
    assert!(report.contains("re-planning is off"), "{report}");
    let report = r.read("tasks/reports/T-0003.md");
    assert!(report.contains("PASS-ready"), "{report}");
    assert!(report.contains("built.txt"), "{report}");
    assert!(!report.contains("a.txt"), "{report}");
    let log = r.read("kb/routing/log.jsonl");
    let rows: Vec<Value> = log
        .lines()
        .skip(1)
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let ids: Vec<&str> = rows.iter().map(|v| v["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["T-0001", "T-0001", "T-0001", "T-0003"], "{log}");
    assert!(rows.iter().all(|v| v["runner"] == "aos"));
    assert_eq!(rows[3]["cost_usd"], json!(0.0015));
    assert!(out.contains("card T-0001: status blocked"), "{out}");
    assert!(out.contains("card T-0003: status done"), "{out}");
    let table: Vec<&str> = out
        .lines()
        .skip_while(|l| !l.starts_with("card     status"))
        .collect();
    assert!(
        table[1].starts_with("T-0001   blocked             3"),
        "{out}"
    );
    assert!(
        table[2].starts_with("T-0002   todo                0"),
        "{out}"
    );
    assert!(table[2].ends_with("skipped: dep T-0001 not done"), "{out}");
    assert!(
        table[3].starts_with("T-0003   done                1"),
        "{out}"
    );
    assert!(table[3].contains("$0.001500"), "{out}");
    assert!(
        table[4].starts_with("total: 3 card(s), done 1, blocked 1, todo 1, request cost $0.002100"),
        "{out}"
    );
}

#[tokio::test]
async fn parallel_two_runs_cards_with_disjoint_scopes_at_once() {
    let r = repo(&[], false);
    let g = r.root().join("gate");
    std::fs::create_dir_all(&g).unwrap();
    std::fs::write(r.root().join(".gitignore"), "gate/\n").unwrap();
    let g = g.to_string_lossy().into_owned();
    let va = format!("sh barrier.sh {g} T-0001 T-0002");
    let vb = format!("sh barrier.sh {g} T-0002 T-0001");
    for c in [
        card("T-0001", "M8", &[], &["a.txt"], &[&va]),
        card("T-0002", "M8", &[], &["b.txt"], &[&vb]),
    ] {
        let id = c["id"].as_str().unwrap();
        let text = serde_json::to_string_pretty(&c).unwrap() + "\n";
        std::fs::write(r.root().join(format!("tasks/{id}.json")), text).unwrap();
    }
    git_out(&r.root(), &["add", "-A"]);
    git_out(
        &r.root(),
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "commit",
            "-q",
            "-m",
            "cards",
        ],
    );
    let cards: Vec<aos_kernel::TaskCard> = ["T-0001", "T-0002"]
        .iter()
        .map(|id| serde_json::from_value(r.card(id)).unwrap())
        .collect();
    let (wa, wb) = (
        card_node(&cards[0]).unwrap().scope.write,
        card_node(&cards[1]).unwrap().scope.write,
    );
    assert!(
        scopes_may_overlap(&wa, &wb),
        "with tasks/** and kb/** the cards would run one at a time"
    );
    let shared: Vec<String> = BOOKKEEPING_WRITE.iter().map(|s| (*s).to_owned()).collect();
    assert!(!scopes_may_overlap(
        &lane_write(&wa, &shared),
        &lane_write(&wb, &shared)
    ));
    let f = fake();
    reply(&f, 10);
    reply(&f, 20);
    let mut o = opts(&r);
    o.parallel = 2;
    let (code, out) = run(&r, deps(f.clone(), ledger(5_000_000)), o).await;
    assert_eq!(code.unwrap(), 0, "{out}");
    assert_eq!(f.requests().len(), 2);
    for id in ["T-0001", "T-0002"] {
        let c = r.card(id);
        assert_eq!(c["status"], "done", "{id}: {out}");
        assert_eq!(attempts(&c), 1);
        assert!(
            r.read(&format!("tasks/reports/{id}.md"))
                .contains("PASS-ready")
        );
    }
    assert!(Path::new(&g).join("T-0001").exists() && Path::new(&g).join("T-0002").exists());
    assert_eq!(r.read("kb/routing/log.jsonl").lines().count(), 3);
}

#[tokio::test]
async fn a_budget_stop_leaves_untouched_cards_todo() {
    let r = repo(
        &[
            card("T-0001", "M8", &[], &["a.txt"], &["true"]),
            card("T-0002", "M8", &[], &["b.txt"], &["true"]),
            card("T-0003", "M8", &["T-0001"], &["c.txt"], &["true"]),
        ],
        false,
    );
    let f = fake();
    reply(&f, 30_000);
    reply(&f, 30_000);
    let l = ledger(50_000);
    let metered = Arc::new(Metered {
        inner: f.clone(),
        ledger: l.clone(),
    });
    let (code, out) = run(&r, deps(metered, l), opts(&r)).await;
    assert_eq!(code.unwrap(), 3, "{out}");
    assert_eq!(f.requests().len(), 1, "{out}");
    assert_eq!(r.card("T-0001")["status"], "done");
    for id in ["T-0002", "T-0003"] {
        let c = r.card(id);
        assert_eq!(c["status"], "todo", "{id}: {out}");
        assert_eq!(attempts(&c), 0);
        assert!(r.read(&format!("tasks/reports/{id}.md")).is_empty());
    }
    assert!(out.contains("budget_exceeded"), "{out}");
    assert!(
        out.contains("total: 3 card(s), done 1, blocked 0, todo 2"),
        "{out}"
    );
}
