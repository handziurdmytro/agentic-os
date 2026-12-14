#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use aos_cli::app::{Deps, SandboxConfig};
use aos_cli::approve::TerminalApprover;
use aos_cli::args::SandboxChoice;
use aos_cli::solve::{JudgeChoice, RouterChoice, SolveRunOpts, solve_with};
use aos_core::{MicroUsd, ModelRef, ProviderId};
use aos_model::fake::FakeProvider;
use aos_model::{
    ChatResponse, Cost, ModelCapabilities, Part, SpendLedger, SpendLimit, StopReason, Usage,
};
use serde_json::json;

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

fn reply(text: &str, cost: u64) -> aos_model::Result<ChatResponse> {
    Ok(ChatResponse {
        model: ModelRef::new(ProviderId::new("anthropic").unwrap(), "claude-opus-5-5").unwrap(),
        parts: vec![Part::Text { text: text.into() }],
        stop: StopReason::EndTurn,
        usage: Usage::default(),
        cost: Cost::Priced(MicroUsd(cost)),
    })
}

fn fake() -> Arc<FakeProvider> {
    Arc::new(
        FakeProvider::new(ProviderId::new("anthropic").unwrap(), 0)
            .with_model("claude-opus-5-5", caps())
            .with_model("claude-sonnet-5-5", caps())
            .with_model("claude-haiku-5-5", caps()),
    )
}

async fn run(verify: &str) -> (i32, String) {
    let fake = fake();
    let plan = json!({"nodes": [{
        "id": "a", "title": "check", "goal": "g", "acceptance": ["ok"],
        "verify": [verify], "complexity": 1, "risk": "low", "deps": []
    }]});
    fake.push(reply(&plan.to_string(), 1000));
    for _ in 0..3 {
        fake.push(reply("done", 10));
    }
    fake.push(reply(
        &json!({"nodes": [{
            "id": "b", "title": "retry", "goal": "g", "acceptance": ["ok"],
            "verify": [verify], "complexity": 5, "risk": "low", "deps": []
        }]})
        .to_string(),
        0,
    ));
    solve(fake, JudgeChoice::None).await
}

fn level(confidence: f64) -> String {
    json!({"answer": aos_kernel::COMPLEXITY_LEVELS[0], "confidence": confidence}).to_string()
}

async fn solve(fake: Arc<FakeProvider>, judge: JudgeChoice) -> (i32, String) {
    let state = tempfile::tempdir().unwrap();
    solve_at(
        fake,
        judge,
        RouterChoice::default(),
        &state.path().join("events.db"),
    )
    .await
}

async fn solve_at(
    fake: Arc<FakeProvider>,
    judge: JudgeChoice,
    router: RouterChoice,
    db: &std::path::Path,
) -> (i32, String) {
    let work = tempfile::tempdir().unwrap();
    let deps = Deps {
        provider: fake,
        ledger: Arc::new(SpendLedger::new(SpendLimit {
            cap: MicroUsd(1_000_000),
            max_requests_per_minute: 1_000,
        })),
        approver: Arc::new(TerminalApprover::new(
            Box::new(std::io::empty()),
            Box::new(std::io::sink()),
            false,
        )),
    };
    let opts = SolveRunOpts {
        text: "check things".into(),
        workdir: work.path().to_path_buf(),
        planner_model: None,
        request: Some("req-cli".into()),
        judge,
        router,
        follow_up: false,
        context: true,
        librarian: true,
        granted: Default::default(),
        parallel: 1,
    };
    let mut out = Vec::new();
    let code = solve_with(
        opts,
        &SandboxConfig::new(SandboxChoice::None),
        deps,
        db,
        &mut out,
    )
    .await
    .unwrap();
    (code, String::from_utf8(out).unwrap())
}

#[tokio::test]
async fn solve_prints_nodes_and_summary() {
    let (code, out) = run("true").await;
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("plan: 1 nodes: a"), "{out}");
    assert!(
        out.contains("node a [claude-haiku-5-5/low] PASS cost $0.000010"),
        "{out}"
    );
    assert!(
        out.contains("verified: verified 1/1, total cost $0.001010, request req-cli"),
        "{out}"
    );
}

#[tokio::test]
async fn solve_failure_exits_nonzero() {
    let (code, out) = run("false").await;
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("FAIL"), "{out}");
    assert!(out.contains("failed: verified 0/1"), "{out}");
}

#[tokio::test]
async fn model_judge_runs_after_commands_and_is_priced() {
    let fake = fake();
    let plan = json!({"nodes": [{
        "id": "a", "title": "check", "goal": "g", "acceptance": ["ok"],
        "verify": ["true"], "complexity": 1, "risk": "low", "deps": []
    }]});
    fake.push(reply(&plan.to_string(), 1000));
    fake.push(reply(&level(0.9), 2));
    fake.push(reply("done", 10));
    fake.push(reply(r#"{"answer":true,"confidence":0.9}"#, 5));
    let (code, out) = solve(fake.clone(), JudgeChoice::Model).await;
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("node a [claude-haiku-5-5/low] PASS cost $0.000015"),
        "{out}"
    );
    assert!(out.contains("total cost $0.001017"), "{out}");
    assert!(out.contains("judge model:"), "{out}");
    assert!(out.contains("  decide accept-1 via model:"), "{out}");
    let sized = &fake.requests()[1];
    assert_eq!(sized.model.model, "claude-haiku-5-5");
    assert!(sized.output_schema.is_some());
    let judged = &fake.requests()[3];
    assert_eq!(judged.model.model, "claude-haiku-5-5");
    assert!(judged.output_schema.is_some());
}

#[tokio::test]
async fn model_judge_rejection_fails_the_node() {
    let fake = fake();
    let plan = json!({"nodes": [{
        "id": "a", "title": "check", "goal": "g", "acceptance": ["ok"],
        "verify": ["true"], "complexity": 1, "risk": "low", "deps": []
    }]});
    fake.push(reply(&plan.to_string(), 0));
    fake.push(reply(&level(0.9), 0));
    for attempt in 0..3 {
        fake.push(reply("done", 0));
        fake.push(reply(r#"{"answer":false,"confidence":0.95}"#, 0));
        if attempt < 2 {
            fake.push(reply(r#"{"answer":"retry_higher","confidence":0.9}"#, 0));
        }
    }
    let (code, out) = solve(fake, JudgeChoice::Model).await;
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("the judge rejected"), "{out}");
}

#[tokio::test]
async fn model_decider_guards_attempt_tool_calls() {
    let fake = fake();
    let plan = json!({"nodes": [{
        "id": "a", "title": "check", "goal": "g", "acceptance": ["ok"],
        "verify": ["true"], "complexity": 1, "risk": "low", "deps": []
    }]});
    fake.push(reply(&plan.to_string(), 0));
    fake.push(reply(&level(0.9), 0));
    fake.push(Ok(ChatResponse {
        model: ModelRef::new(ProviderId::new("anthropic").unwrap(), "claude-haiku-5-5").unwrap(),
        parts: vec![Part::ToolCall {
            id: "c1".into(),
            name: "write_file".into(),
            input: json!({"path": "a.txt", "content": "x"}),
        }],
        stop: StopReason::ToolUse,
        usage: Usage::default(),
        cost: Cost::Priced(MicroUsd(0)),
    }));
    fake.push(reply(r#"{"answer":true,"confidence":0.95}"#, 4));
    fake.push(reply("done", 0));
    fake.push(reply(r#"{"answer":true,"confidence":0.9}"#, 0));
    let (code, out) = solve(fake.clone(), JudgeChoice::Model).await;
    assert_eq!(code, 0, "{out}");
    let requests = fake.requests();
    let Part::Text { text } = &requests[3].messages[0].parts[0] else {
        panic!("expected text");
    };
    assert!(text.contains("unrelated to the task"), "{text}");
    let result = requests[4].messages.last().unwrap();
    let Part::ToolResult {
        content, is_error, ..
    } = &result.parts[0]
    else {
        panic!("expected a tool result");
    };
    assert!(*is_error);
    assert!(
        matches!(&content[0], Part::Text { text } if text.starts_with("blocked by guard")),
        "{content:?}"
    );
    assert!(out.contains("PASS cost $0.000004"), "{out}");
}

fn one_node_plan() -> String {
    json!({"nodes": [{
        "id": "a", "title": "check", "goal": "g", "acceptance": ["ok"],
        "verify": ["true"], "complexity": 1, "risk": "low", "deps": []
    }]})
    .to_string()
}

async fn routed_sources(db: &std::path::Path) -> Vec<String> {
    use aos_store::EventLog;
    let log = aos_store::SqliteEventLog::open(db).await.unwrap();
    let events = log
        .read(&aos_core::SessionId::new("req-cli").unwrap(), 0)
        .await
        .unwrap();
    events
        .into_iter()
        .filter_map(|e| match e.kind {
            aos_core::EventKind::NodeRouted { source, .. } => Some(source),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn solve_with_an_empty_db_routes_by_policy() {
    for router in [RouterChoice::Stats, RouterChoice::Policy] {
        let fake = fake();
        fake.push(reply(&one_node_plan(), 1000));
        fake.push(reply("done", 10));
        let state = tempfile::tempdir().unwrap();
        let db = state.path().join("events.db");
        let (code, out) = solve_at(fake, JudgeChoice::None, router, &db).await;
        assert_eq!(code, 0, "{out}");
        assert!(out.contains("node a [claude-haiku-5-5/low] PASS"), "{out}");
        assert_eq!(routed_sources(&db).await, ["policy"]);
    }
}

#[tokio::test]
async fn follow_up_continues_the_request_in_its_workdir() {
    let fake = fake();
    let node = |id: &str, deps: &[&str]| {
        json!({"nodes": [{
            "id": id, "title": format!("node {id}"), "goal": "g", "acceptance": ["ok"],
            "verify": ["true"], "complexity": 1, "risk": "low", "deps": deps
        }]})
        .to_string()
    };
    fake.push(reply(&node("a", &[]), 1000));
    fake.push(reply("done", 10));
    fake.push(reply(&node("b", &["a"]), 500));
    fake.push(reply("done", 20));
    let state = tempfile::tempdir().unwrap();
    let db = state.path().join("events.db");
    let work = tempfile::tempdir().unwrap();
    let deps = || Deps {
        provider: fake.clone(),
        ledger: Arc::new(SpendLedger::new(SpendLimit {
            cap: MicroUsd(5_000_000),
            max_requests_per_minute: 1_000,
        })),
        approver: Arc::new(TerminalApprover::new(
            Box::new(std::io::empty()),
            Box::new(std::io::sink()),
            false,
        )),
    };
    let opts = |text: &str, workdir: std::path::PathBuf, follow_up: bool| SolveRunOpts {
        text: text.into(),
        workdir,
        planner_model: None,
        request: Some("req-fu".into()),
        judge: JudgeChoice::None,
        router: RouterChoice::Policy,
        follow_up,
        context: true,
        librarian: true,
        granted: Default::default(),
        parallel: 1,
    };
    let cfg = SandboxConfig::new(SandboxChoice::None);
    let mut out = Vec::new();
    let first = opts("make a", work.path().to_path_buf(), false);
    assert_eq!(
        solve_with(first, &cfg, deps(), &db, &mut out)
            .await
            .unwrap(),
        0
    );
    let workdir = aos_cli::solve::follow_up_workdir(&db, "req-fu")
        .await
        .unwrap();
    assert_eq!(workdir, work.path().canonicalize().unwrap());
    let mut out = Vec::new();
    let second = opts("also b", workdir, true);
    let code = solve_with(second, &cfg, deps(), &db, &mut out)
        .await
        .unwrap();
    let out = String::from_utf8(out).unwrap();
    assert_eq!(code, 0, "{out}");
    assert!(out.starts_with("follow-up of request req-fu"), "{out}");
    assert!(out.contains("plan: 1 nodes: b"), "{out}");
    assert!(!out.contains("node a ["), "{out}");
    assert!(out.contains("node b [claude-haiku-5-5/low] PASS"), "{out}");
    assert!(
        out.contains("verified: verified 2/2, total cost $0.001530, request req-fu"),
        "{out}"
    );
}

#[tokio::test]
async fn solve_uses_a_workdir_kb_read_only_in_the_context_pack() {
    let mut exact = caps();
    exact.exact_token_count = true;
    let fake = Arc::new(
        FakeProvider::new(ProviderId::new("anthropic").unwrap(), 5)
            .with_model("claude-opus-5-5", exact)
            .with_model("claude-sonnet-5-5", exact)
            .with_model("claude-haiku-5-5", exact),
    );
    let plan = json!({"nodes": [{
        "id": "a", "title": "retry the upload", "goal": "retry the upload once on failure",
        "acceptance": ["ok"], "verify": ["true"], "complexity": 1, "risk": "low", "deps": [],
        "read": ["notes.txt"]
    }]});
    fake.push(reply(&plan.to_string(), 1000));
    fake.push(reply("done", 10));
    let work = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let db = state.path().join("events.db");
    std::fs::create_dir_all(work.path().join("kb/patterns")).unwrap();
    let entry = "---\nid: upload-retry\ntype: pattern\ntitle: upload retry\nsummary: retry the upload once\ntags: [upload]\nrelated: []\nsources: [src/lib.rs]\nstatus: active\nconfidence: verified\nlast_verified: 2026-12-13@abc1234\n---\n# upload retry\n\nRetry the upload once.\n";
    let entry_path = work.path().join("kb/patterns/upload-retry.md");
    std::fs::write(&entry_path, entry).unwrap();
    std::fs::write(work.path().join("notes.txt"), "upload notes\n").unwrap();
    let deps = Deps {
        provider: fake.clone(),
        ledger: Arc::new(SpendLedger::new(SpendLimit {
            cap: MicroUsd(1_000_000),
            max_requests_per_minute: 1_000,
        })),
        approver: Arc::new(TerminalApprover::new(
            Box::new(std::io::empty()),
            Box::new(std::io::sink()),
            false,
        )),
    };
    let opts = SolveRunOpts {
        text: "retry uploads".into(),
        workdir: work.path().to_path_buf(),
        planner_model: None,
        request: Some("req-kb".into()),
        judge: JudgeChoice::None,
        router: RouterChoice::Policy,
        follow_up: false,
        context: true,
        librarian: true,
        granted: Default::default(),
        parallel: 1,
    };
    let mut out = Vec::new();
    let code = solve_with(
        opts,
        &SandboxConfig::new(SandboxChoice::None),
        deps,
        &db,
        &mut out,
    )
    .await
    .unwrap();
    let out = String::from_utf8(out).unwrap();
    assert_eq!(code, 0, "{out}");
    let log = aos_store::SqliteEventLog::open(&db).await.unwrap();
    use aos_store::EventLog;
    let events = log
        .read(&aos_core::SessionId::new("req-kb").unwrap(), 0)
        .await
        .unwrap();
    let items: Vec<String> = events
        .iter()
        .find_map(|e| match &e.kind {
            aos_core::EventKind::ContextAssembled { items, error, .. } => {
                assert!(error.is_none(), "{error:?}");
                Some(items.iter().map(|i| i.source.clone()).collect())
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(items, ["kb:upload-retry", "notes.txt"]);
    let task = &fake.requests()[1];
    let aos_model::Part::Text { text } = &task.messages[0].parts[0] else {
        panic!("expected text");
    };
    assert!(
        text.contains("=== kb:upload-retry\nretry the upload once"),
        "{text}"
    );
    assert_eq!(std::fs::read_to_string(&entry_path).unwrap(), entry);
    let key = aos_cli::context::project_key(&work.path().canonicalize().unwrap());
    assert!(state.path().join("kb").join(key).is_dir());
}

#[tokio::test]
async fn no_context_logs_no_context_event() {
    let fake = fake();
    let plan = json!({"nodes": [{
        "id": "a", "title": "check", "goal": "g", "acceptance": ["ok"],
        "verify": ["true"], "complexity": 1, "risk": "low", "deps": []
    }]});
    fake.push(reply(&plan.to_string(), 1000));
    fake.push(reply("done", 10));
    let work = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let db = state.path().join("events.db");
    let deps = Deps {
        provider: fake,
        ledger: Arc::new(SpendLedger::new(SpendLimit {
            cap: MicroUsd(1_000_000),
            max_requests_per_minute: 1_000,
        })),
        approver: Arc::new(TerminalApprover::new(
            Box::new(std::io::empty()),
            Box::new(std::io::sink()),
            false,
        )),
    };
    let opts = SolveRunOpts {
        text: "check".into(),
        workdir: work.path().to_path_buf(),
        planner_model: None,
        request: Some("req-noctx".into()),
        judge: JudgeChoice::None,
        router: RouterChoice::Policy,
        follow_up: false,
        context: false,
        librarian: true,
        granted: Default::default(),
        parallel: 1,
    };
    let mut out = Vec::new();
    let code = solve_with(
        opts,
        &SandboxConfig::new(SandboxChoice::None),
        deps,
        &db,
        &mut out,
    )
    .await
    .unwrap();
    assert_eq!(code, 0);
    let log = aos_store::SqliteEventLog::open(&db).await.unwrap();
    use aos_store::EventLog;
    let events = log
        .read(&aos_core::SessionId::new("req-noctx").unwrap(), 0)
        .await
        .unwrap();
    assert!(
        !events
            .iter()
            .any(|e| matches!(e.kind, aos_core::EventKind::ContextAssembled { .. }))
    );
    assert!(!state.path().join("kb").exists());
}

async fn solve_with_marker(
    librarian: bool,
) -> (std::path::PathBuf, Vec<aos_core::Event>, tempfile::TempDir) {
    let fake = fake();
    let plan = json!({"nodes": [{
        "id": "a", "title": "make the marker", "goal": "g", "acceptance": ["ok"],
        "verify": ["sh check.sh"], "complexity": 1, "risk": "low", "deps": []
    }]});
    fake.push(reply(&plan.to_string(), 1000));
    fake.push(reply("first", 10));
    fake.push(reply("second", 10));
    fake.push(reply(
        &json!({"lessons": [{
            "title": "Marker file gates verify",
            "symptom": "verify exits 1 on the first run",
            "cause": "the check needs a marker file",
            "fix": "create the marker file first",
            "tags": ["verify"],
            "update_of": null
        }]})
        .to_string(),
        5,
    ));
    let work = tempfile::tempdir().unwrap();
    std::fs::write(
        work.path().join("check.sh"),
        "test -f marker && exit 0\ntouch marker\nexit 1\n",
    )
    .unwrap();
    let state = tempfile::tempdir().unwrap();
    let db = state.path().join("events.db");
    let deps = Deps {
        provider: fake,
        ledger: Arc::new(SpendLedger::new(SpendLimit {
            cap: MicroUsd(1_000_000),
            max_requests_per_minute: 1_000,
        })),
        approver: Arc::new(TerminalApprover::new(
            Box::new(std::io::empty()),
            Box::new(std::io::sink()),
            false,
        )),
    };
    let opts = SolveRunOpts {
        text: "make the marker".into(),
        workdir: work.path().to_path_buf(),
        planner_model: None,
        request: Some("req-lesson".into()),
        judge: JudgeChoice::None,
        router: RouterChoice::Policy,
        follow_up: false,
        context: true,
        librarian,
        granted: Default::default(),
        parallel: 1,
    };
    let mut cfg = SandboxConfig::new(SandboxChoice::None);
    cfg.allow_cmds = vec!["sh check.sh".into()];
    let mut out = Vec::new();
    let code = solve_with(opts, &cfg, deps, &db, &mut out).await.unwrap();
    assert_eq!(code, 0, "{}", String::from_utf8_lossy(&out));
    let log = aos_store::SqliteEventLog::open(&db).await.unwrap();
    use aos_store::EventLog;
    let events = log
        .read(&aos_core::SessionId::new("req-lesson").unwrap(), 0)
        .await
        .unwrap();
    let learned =
        aos_cli::context::learned_kb_dir(state.path(), &work.path().canonicalize().unwrap());
    drop(work);
    (learned, events, state)
}

#[tokio::test]
async fn solve_records_a_lesson_in_the_learned_kb() {
    let (learned, events, _state) = solve_with_marker(true).await;
    assert!(
        learned
            .join("gotchas/marker-file-gates-verify.md")
            .is_file(),
        "{events:?}"
    );
    assert!(events.iter().any(|e| matches!(
        &e.kind,
        aos_core::EventKind::LessonsRecorded { written, cost, .. }
            if written == &["marker-file-gates-verify"] && *cost == MicroUsd(5)
    )));
}

#[tokio::test]
async fn no_librarian_records_no_lesson() {
    let (learned, events, _state) = solve_with_marker(false).await;
    assert!(!learned.join("gotchas").exists());
    assert!(
        !events
            .iter()
            .any(|e| matches!(e.kind, aos_core::EventKind::LessonsRecorded { .. }))
    );
}
