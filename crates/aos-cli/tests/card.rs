#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use aos_cli::app::{AppError, Deps, SandboxConfig};
use aos_cli::approve::TerminalApprover;
use aos_cli::args::SandboxChoice;
use aos_cli::card::{CardRunOpts, run_card, with_default_env};
use aos_cli::solve::{JudgeChoice, RouterChoice};
use aos_core::{MicroUsd, ModelRef, ProviderId};
use aos_model::fake::FakeProvider;
use aos_model::{
    ChatResponse, Cost, ModelCapabilities, Part, SpendLedger, SpendLimit, StopReason, Usage,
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

fn source_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn card(id: &str, status: &str, deps: &[&str], complexity: u8, verify: &[&str]) -> Value {
    json!({
        "id": id, "title": format!("Card {id} under test"), "status": status,
        "milestone": "M8", "kind": "docs", "goal": "Write the generated file.",
        "why": "The self-hosting test needs a card.", "acceptance": ["built.txt exists"],
        "scope": {"read": [], "write": ["built.txt"]}, "deps": deps,
        "complexity": complexity, "risk": "low", "tier": "sonnet", "effort": "medium",
        "advisor": false, "context_budget_tokens": 20000, "kb_refs": [],
        "verify": verify, "attempts": []
    })
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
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
        "{\"id\":\"T-0001\",\"kind\":\"docs\",\"complexity\":1,\"tier\":\"haiku\",\"effort\":\"low\",\"advisor\":false,\"result\":\"pass\",\"attempts\":1,\"cost_usd\":null,\"date\":\"2026-12-01\"}\n",
    )
    .unwrap();
    std::fs::write(
        root.join("check.sh"),
        "[ \"$CARGO_BUILD_JOBS\" = 2 ] && touch built.txt\n",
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
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["add", "-A"]);
    git(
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

fn deps(f: Arc<FakeProvider>) -> Deps {
    Deps {
        provider: f,
        ledger: Arc::new(SpendLedger::new(SpendLimit {
            cap: MicroUsd(5_000_000),
            max_requests_per_minute: 1_000,
        })),
        approver: Arc::new(TerminalApprover::new(
            Box::new(std::io::empty()),
            Box::new(std::io::sink()),
            false,
        )),
    }
}

fn opts(r: &Repo, id: &str, respect_tier: bool) -> CardRunOpts {
    CardRunOpts {
        id: id.into(),
        workdir: r.root(),
        respect_tier,
        allow_replan: false,
        judge: JudgeChoice::None,
        router: RouterChoice::Policy,
        context: false,
        librarian: false,
        planner_model: None,
        request: Some(format!("card-{id}-test")),
    }
}

fn cfg() -> SandboxConfig {
    SandboxConfig {
        allow_cmds: vec!["sh check.sh".into(), "false".into()],
        env: with_default_env(vec![]),
        ..SandboxConfig::new(SandboxChoice::None)
    }
}

async fn run(r: &Repo, f: Arc<FakeProvider>, o: CardRunOpts) -> (Result<i32, AppError>, String) {
    let mut out = Vec::new();
    let code = run_card(
        o,
        &cfg(),
        deps(f),
        &r.state.path().join("events.db"),
        &mut out,
    )
    .await;
    (code, String::from_utf8(out).unwrap())
}

fn have_jq() -> bool {
    Command::new("jq")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

#[tokio::test]
async fn a_verified_card_run_with_the_repo_task_script_records_everything() {
    if !have_jq() {
        eprintln!("skipping: jq is not installed");
        return;
    }
    let r = repo(
        &[
            card("T-0001", "done", &[], 1, &["true"]),
            card("T-0002", "todo", &["T-0001"], 1, &["sh check.sh"]),
        ],
        true,
    );
    let f = fake();
    reply(&f, 1_500);
    let (code, out) = run(&r, f.clone(), opts(&r, "T-0002", false)).await;
    assert_eq!(code.unwrap(), 0, "{out}");
    assert_eq!(f.requests().len(), 1, "one agent call, no planner call");
    assert!(
        out.contains("routing: AOS router (card tier sonnet/medium ignored"),
        "{out}"
    );
    assert!(out.contains("card T-0002: status done"), "{out}");
    let c = r.card("T-0002");
    assert_eq!(c["status"], "done");
    let attempts = c["attempts"].as_array().unwrap();
    assert_eq!(attempts.len(), 1);
    assert_eq!(attempts[0]["n"], 1);
    assert_eq!(attempts[0]["tier"], "haiku");
    assert_eq!(attempts[0]["effort"], "low");
    assert_eq!(attempts[0]["result"], "pass");
    assert_eq!(attempts[0]["report"], "tasks/reports/T-0002.md");
    let validate = Command::new("bash")
        .arg(r.root().join("scripts/task.sh"))
        .args(["validate", "T-0002"])
        .env("CLAUDE_PROJECT_DIR", r.root())
        .output()
        .unwrap();
    assert!(validate.status.success(), "{validate:?}");
    let report = r.read("tasks/reports/T-0002.md");
    assert!(
        report.starts_with("# T-0002: Card T-0002 under test — report"),
        "{report}"
    );
    assert!(report.contains("Tier: haiku/low · Advisor: no"), "{report}");
    assert!(report.contains("PASS-ready"), "{report}");
    assert!(report.contains("built.txt"), "{report}");
    assert!(report.contains("$0.001500"), "{report}");
    for s in aos_cli::card::DEFAULT_SECTIONS {
        assert!(report.contains(&format!("\n## {s}\n")), "{s}: {report}");
    }
    let log = r.read("kb/routing/log.jsonl");
    let rows: Vec<&str> = log.lines().collect();
    assert_eq!(rows.len(), 2, "{log}");
    let row: Value = serde_json::from_str(rows[1]).unwrap();
    assert_eq!(row["id"], "T-0002");
    assert_eq!(row["tier"], "haiku");
    assert_eq!(row["result"], "pass");
    assert_eq!(row["attempts"], 1);
    assert_eq!(row["cost_usd"], json!(0.0015));
}

#[tokio::test]
async fn a_failed_ladder_blocks_the_card_and_records_every_attempt() {
    let r = repo(&[card("T-0003", "todo", &[], 4, &["false"])], false);
    let f = fake();
    for _ in 0..3 {
        reply(&f, 100);
    }
    let (code, out) = run(&r, f.clone(), opts(&r, "T-0003", false)).await;
    assert_eq!(code.unwrap(), 1, "{out}");
    assert_eq!(f.requests().len(), 3, "{out}");
    let c = r.card("T-0003");
    assert_eq!(c["status"], "blocked");
    let tiers: Vec<(&str, &str, &str)> = c["attempts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| {
            (
                a["tier"].as_str().unwrap(),
                a["effort"].as_str().unwrap(),
                a["result"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        tiers,
        [
            ("opus", "medium", "fail"),
            ("opus", "high", "fail"),
            ("fable", "high", "fail")
        ]
    );
    let raw = r.read("tasks/T-0003.json");
    let at = |k: &str| raw.find(&format!("\"{k}\"")).unwrap();
    assert!(
        at("id") < at("status") && at("status") < at("milestone") && at("verify") < at("attempts")
    );
    let report = r.read("tasks/reports/T-0003.md");
    assert!(report.contains("BLOCKED"), "{report}");
    assert!(report.contains("re-planning is off"), "{report}");
    assert_eq!(r.read("kb/routing/log.jsonl").lines().count(), 4);
}

#[tokio::test]
async fn unfinished_deps_are_refused_before_any_model_call() {
    let r = repo(
        &[
            card("T-0001", "todo", &[], 1, &["true"]),
            card("T-0002", "todo", &["T-0001"], 1, &["true"]),
        ],
        false,
    );
    let f = fake();
    let (code, out) = run(&r, f.clone(), opts(&r, "T-0002", false)).await;
    let err = code.unwrap_err();
    assert!(err.to_string().contains("deps not done: T-0001"), "{err}");
    assert_eq!(err.exit_code(), 2);
    assert!(f.requests().is_empty());
    assert!(out.is_empty(), "{out}");
    assert_eq!(r.card("T-0002")["status"], "todo");
    assert!(r.read("tasks/reports/T-0002.md").is_empty());
}

#[tokio::test]
async fn respect_tier_sets_the_floor_of_the_first_rung() {
    let r = repo(&[card("T-0004", "todo", &[], 1, &["true"])], false);
    let f = fake();
    reply(&f, 0);
    let (code, out) = run(&r, f.clone(), opts(&r, "T-0004", true)).await;
    assert_eq!(code.unwrap(), 0, "{out}");
    assert!(
        out.contains("routing: card tier floor sonnet/medium"),
        "{out}"
    );
    assert_eq!(f.requests()[0].model.model, "claude-sonnet-5-5");
    let c = r.card("T-0004");
    assert_eq!(c["attempts"][0]["tier"], "sonnet");
    assert_eq!(c["status"], "done");
    assert!(r.read("tasks/reports/T-0004.md").contains("--respect-tier"));
}
