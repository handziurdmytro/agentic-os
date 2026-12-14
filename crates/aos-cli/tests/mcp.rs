#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use aos_cli::app::{Deps, SandboxConfig};
use aos_cli::approve::TerminalApprover;
use aos_cli::args::SandboxChoice;
use aos_cli::mcp::{self, McpHandle};
use aos_cli::solve::{self, JudgeChoice, RouterChoice, SolveRunOpts, solve_with};
use aos_core::{EventKind, MicroUsd, ModelRef, ProviderId, SessionId};
use aos_mcp::{EnvCredentialProxy, McpConfig, McpServers};
use aos_model::fake::FakeProvider;
use aos_model::{
    ChatResponse, Cost, ModelCapabilities, Part, SpendLedger, SpendLimit, StopReason, Usage,
};
use aos_store::EventLog;
use serde_json::json;

fn script() -> String {
    concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../aos-mcp/tests/fixtures/fake_server.sh"
    )
    .to_owned()
}

fn write_config(dir: &Path, extra: &str) -> PathBuf {
    let path = dir.join("mcp.toml");
    std::fs::write(
        &path,
        format!(
            "[servers.fake]\ncommand = \"bash\"\nargs = [{:?}, \"extra\"]\nenv = [\"PATH\"]\ntrust_read_only_hint = true\ntimeout_secs = 5\n{extra}",
            script()
        ),
    )
    .unwrap();
    path
}

#[tokio::test]
async fn mcp_list_prints_server_tool_and_risk() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_config(dir.path(), "");
    let mut out = Vec::new();
    let code = mcp::list(Some(&path), &mut out).await.unwrap();
    let out = String::from_utf8(out).unwrap();
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains(&format!("config: {}", path.display())),
        "{out}"
    );
    assert!(out.contains("fake: ok, 7 tools"), "{out}");
    assert!(out.contains("  echo  read_only  mcp__fake__echo"), "{out}");
    assert!(
        out.contains("  fail  irreversible  mcp__fake__fail"),
        "{out}"
    );
    assert!(
        out.contains("warning: fake: skipped tool \"bad.name\""),
        "{out}"
    );
}

#[tokio::test]
async fn mcp_list_reports_a_failed_server_and_exits_1() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_config(
        dir.path(),
        "[servers.broken]\ncommand = \"/nonexistent/aos-mcp-server\"\n",
    );
    let mut out = Vec::new();
    let code = mcp::list(Some(&path), &mut out).await.unwrap();
    let out = String::from_utf8(out).unwrap();
    assert_eq!(code, 1, "{out}");
    assert!(
        out.contains("broken: error: MCP server broken: cannot start"),
        "{out}"
    );
    assert!(out.contains("fake: ok, 7 tools"), "{out}");
}

#[tokio::test]
async fn an_explicit_missing_or_invalid_config_is_a_configuration_error() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("none.toml");
    let err = mcp::list(Some(&missing), &mut Vec::new())
        .await
        .unwrap_err();
    assert_eq!(err.exit_code(), 2);
    let bad = dir.path().join("bad.toml");
    std::fs::write(&bad, "[servers.a]\nnope = 1\n").unwrap();
    let err = mcp::connect(Some(&bad), &mut Vec::new()).await.unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert_eq!(
        mcp::config_path(None, |_| Some(dir.path().display().to_string())),
        None
    );
}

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

fn reply(parts: Vec<Part>, stop: StopReason) -> aos_model::Result<ChatResponse> {
    Ok(ChatResponse {
        model: ModelRef::new(ProviderId::new("anthropic").unwrap(), "claude-haiku-5-5").unwrap(),
        parts,
        stop,
        usage: Usage::default(),
        cost: Cost::Priced(MicroUsd(0)),
    })
}

fn text(t: &str) -> aos_model::Result<ChatResponse> {
    reply(vec![Part::Text { text: t.into() }], StopReason::EndTurn)
}

#[tokio::test]
async fn solve_offers_only_granted_mcp_tools_and_runs_them_without_the_approver() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = McpConfig::load(&write_config(dir.path(), "")).unwrap();
    config.servers.get_mut("fake").unwrap().trust_read_only_hint = false;
    let servers = McpServers::connect(&config).await;
    let mut cfg = SandboxConfig::new(SandboxChoice::None);
    cfg.mcp = McpHandle::new(servers);

    let fake = Arc::new(
        FakeProvider::new(ProviderId::new("anthropic").unwrap(), 0)
            .with_model("claude-opus-5-5", caps())
            .with_model("claude-sonnet-5-5", caps())
            .with_model("claude-haiku-5-5", caps()),
    );
    fake.push(text(
        &json!({"nodes": [{
            "id": "a", "title": "call", "goal": "g", "acceptance": ["ok"],
            "verify": ["true"], "complexity": 1, "risk": "low", "deps": []
        }]})
        .to_string(),
    ));
    fake.push(reply(
        vec![Part::ToolCall {
            id: "c1".into(),
            name: "mcp__fake__echo".into(),
            input: json!({}),
        }],
        StopReason::ToolUse,
    ));
    fake.push(text("done"));

    let state = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let db = state.path().join("events.db");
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
        text: "call the echo tool".into(),
        workdir: work.path().to_path_buf(),
        planner_model: None,
        request: Some("req-mcp".into()),
        judge: JudgeChoice::None,
        router: RouterChoice::Policy,
        follow_up: false,
        context: false,
        librarian: false,
        granted: solve::granted(&["fake/echo".to_owned()], &[]).unwrap(),
        parallel: 1,
    };
    let mut out = Vec::new();
    let code = solve_with(opts, &cfg, deps, &db, &mut out).await.unwrap();
    let out = String::from_utf8(out).unwrap();
    assert_eq!(code, 0, "{out}");

    let requests = fake.requests();
    let attempt = &requests[1];
    let tools: Vec<&str> = attempt.tools.iter().map(|t| t.name.as_str()).collect();
    assert!(tools.contains(&"mcp__fake__echo"), "{tools:?}");
    assert!(!tools.contains(&"mcp__fake__fail"), "{tools:?}");
    assert!(tools.contains(&"read_file"), "{tools:?}");
    let echo = attempt
        .tools
        .iter()
        .find(|t| t.name == "mcp__fake__echo")
        .unwrap();
    assert!(!echo.strict);
    let result = requests[2].messages.last().unwrap();
    let Part::ToolResult {
        content, is_error, ..
    } = &result.parts[0]
    else {
        panic!("expected a tool result");
    };
    assert!(!*is_error, "{content:?}");
    assert!(
        matches!(&content[0], Part::Text { text } if text.starts_with("hello")),
        "{content:?}"
    );

    let log = aos_store::SqliteEventLog::open(&db).await.unwrap();
    let mut approvals = Vec::new();
    for attempt in 0..3 {
        let session = SessionId::new(format!("req-mcp-a-{attempt}")).unwrap();
        for e in log.read(&session, 0).await.unwrap() {
            if let EventKind::ToolApproval {
                approved, reason, ..
            } = e.kind
            {
                approvals.push((approved, reason));
            }
        }
    }
    assert_eq!(
        approvals,
        [(true, aos_harness::agent::GRANTED_REASON.to_owned())]
    );
}

const E2E_SECRET: &str = "tok-test-e2e-2468/q+r=s t";

fn every_file_under(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            out.extend(every_file_under(&path));
        } else {
            out.push((path.clone(), std::fs::read(&path).unwrap()));
        }
    }
    out
}

fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack
        .windows(needle.len())
        .any(|w| w == needle.as_bytes())
}

#[tokio::test]
async fn solve_keeps_an_mcp_secret_out_of_the_event_log_and_every_model_request() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_config(
        dir.path(),
        "[servers.fake.auth]\nsecret_env = [\"FAKE_SECRET\"]\n",
    );
    let config = McpConfig::load(&path).unwrap();
    let proxy =
        EnvCredentialProxy::from_lookup(|k| (k == "FAKE_SECRET").then(|| E2E_SECRET.to_owned()));
    let servers = McpServers::connect_with(&config, &proxy).await;
    assert!(!servers.any_failed(), "{:?}", servers.servers());
    let mut cfg = SandboxConfig::new(SandboxChoice::None);
    cfg.mcp = McpHandle::new(servers);

    let fake = Arc::new(
        FakeProvider::new(ProviderId::new("anthropic").unwrap(), 0)
            .with_model("claude-opus-5-5", caps())
            .with_model("claude-sonnet-5-5", caps())
            .with_model("claude-haiku-5-5", caps()),
    );
    fake.push(text(
        &json!({"nodes": [{
            "id": "a", "title": "leak", "goal": "g", "acceptance": ["ok"],
            "verify": ["true"], "complexity": 1, "risk": "low", "deps": []
        }]})
        .to_string(),
    ));
    for (id, name) in [("c1", "mcp__fake__secret"), ("c2", "mcp__fake__secret_err")] {
        fake.push(reply(
            vec![Part::ToolCall {
                id: id.into(),
                name: name.into(),
                input: json!({}),
            }],
            StopReason::ToolUse,
        ));
    }
    fake.push(text("done"));

    let state = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let db = state.path().join("events.db");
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
        text: "call the secret tools".into(),
        workdir: work.path().to_path_buf(),
        planner_model: None,
        request: Some("req-secret".into()),
        judge: JudgeChoice::None,
        router: RouterChoice::Policy,
        follow_up: false,
        context: false,
        librarian: false,
        granted: solve::granted(
            &["fake/secret".to_owned(), "fake/secret_err".to_owned()],
            &[],
        )
        .unwrap(),
        parallel: 1,
    };
    let mut out = Vec::new();
    let code = solve_with(opts, &cfg, deps, &db, &mut out).await.unwrap();
    let out = String::from_utf8(out).unwrap();
    assert_eq!(code, 0, "{out}");
    assert!(!out.contains(E2E_SECRET), "{out}");

    let requests = format!("{:?}", fake.requests());
    assert!(!requests.contains(E2E_SECRET));
    assert!(requests.contains("uses [redacted:FAKE_SECRET]"));
    assert!(requests.contains("raw=[redacted:FAKE_SECRET] b64=[redacted:FAKE_SECRET]"));
    assert!(requests.contains("denied for [redacted:FAKE_SECRET]"));

    let files = every_file_under(state.path());
    assert!(files.iter().any(|(p, _)| p.starts_with(&db)));
    for (path, bytes) in &files {
        assert!(!contains(bytes, E2E_SECRET), "{}", path.display());
    }
    let log = aos_store::SqliteEventLog::open(&db).await.unwrap();
    let mut results = 0;
    for attempt in 0..3 {
        let session = SessionId::new(format!("req-secret-a-{attempt}")).unwrap();
        for e in log.read(&session, 0).await.unwrap() {
            let line = serde_json::to_string(&e).unwrap();
            assert!(!line.contains(E2E_SECRET), "{line}");
            if line.contains("[redacted:FAKE_SECRET]") {
                results += 1;
            }
        }
    }
    assert!(results >= 2, "{results}");
}

const M6_SECRET: &str = "tok-test-m6-1357";

fn tool_call(id: &str, name: &str, input: serde_json::Value) -> aos_model::Result<ChatResponse> {
    reply(
        vec![Part::ToolCall {
            id: id.into(),
            name: name.into(),
            input,
        }],
        StopReason::ToolUse,
    )
}

#[tokio::test]
async fn m6_scenario_scopes_grants_and_secrets_hold_together() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_config(
        dir.path(),
        "[servers.fake.auth]\nsecret_env = [\"FAKE_SECRET\"]\n",
    );
    let config = McpConfig::load(&path).unwrap();
    let proxy =
        EnvCredentialProxy::from_lookup(|k| (k == "FAKE_SECRET").then(|| M6_SECRET.to_owned()));
    let servers = McpServers::connect_with(&config, &proxy).await;
    assert!(!servers.any_failed(), "{:?}", servers.servers());
    let mut cfg = SandboxConfig::new(SandboxChoice::None);
    cfg.mcp = McpHandle::new(servers);

    let fake = Arc::new(
        FakeProvider::new(ProviderId::new("anthropic").unwrap(), 0)
            .with_model("claude-opus-5-5", caps())
            .with_model("claude-sonnet-5-5", caps())
            .with_model("claude-haiku-5-5", caps()),
    );
    fake.push(text(
        &json!({"nodes": [{
            "id": "a", "title": "scoped", "goal": "g", "acceptance": ["ok"],
            "write": ["src/**"],
            "verify": ["test -f src/ok.txt"], "complexity": 1, "risk": "low", "deps": []
        }]})
        .to_string(),
    ));
    fake.push(tool_call(
        "c1",
        "write_file",
        json!({"path": "src/ok.txt", "content": "ok"}),
    ));
    fake.push(tool_call(
        "c2",
        "write_file",
        json!({"path": "notes.txt", "content": "nope"}),
    ));
    fake.push(tool_call("c3", "mcp__fake__secret", json!({})));
    fake.push(text("done"));

    let state = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let git = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(work.path())
        .status()
        .unwrap();
    assert!(git.success());
    let db = state.path().join("events.db");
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
        text: "write src/ok.txt and use the secret tool".into(),
        workdir: work.path().to_path_buf(),
        planner_model: None,
        request: Some("req-m6".into()),
        judge: JudgeChoice::None,
        router: RouterChoice::Policy,
        follow_up: false,
        context: false,
        librarian: false,
        granted: solve::granted(&["fake/secret".to_owned()], &[]).unwrap(),
        parallel: 1,
    };
    let mut out = Vec::new();
    let code = solve_with(opts, &cfg, deps, &db, &mut out).await.unwrap();
    let out = String::from_utf8(out).unwrap();
    assert_eq!(code, 0, "{out}");
    assert!(!out.contains(M6_SECRET), "{out}");

    assert!(work.path().join("src/ok.txt").exists());
    assert!(!work.path().join("notes.txt").exists());

    let all = fake.requests();
    let tools: Vec<&str> = all[1].tools.iter().map(|t| t.name.as_str()).collect();
    assert!(tools.contains(&"mcp__fake__secret"), "{tools:?}");
    assert!(!tools.contains(&"mcp__fake__secret_err"), "{tools:?}");
    assert!(!tools.contains(&"mcp__fake__echo"), "{tools:?}");
    let requests = format!("{all:?}");
    assert!(!requests.contains(M6_SECRET));
    assert!(requests.contains("[redacted:FAKE_SECRET]"));

    let log = aos_store::SqliteEventLog::open(&db).await.unwrap();
    let mut denied = 0;
    let mut approvals = Vec::new();
    let mut redacted_results = 0;
    for attempt in 0..3 {
        let session = SessionId::new(format!("req-m6-a-{attempt}")).unwrap();
        for e in log.read(&session, 0).await.unwrap() {
            let line = serde_json::to_string(&e).unwrap();
            assert!(!line.contains(M6_SECRET), "{line}");
            if line.contains("[redacted:") {
                redacted_results += 1;
            }
            match e.kind {
                EventKind::CapabilityDenied { .. } => denied += 1,
                EventKind::ToolApproval {
                    approved, reason, ..
                } => approvals.push((approved, reason)),
                _ => {}
            }
        }
    }
    assert_eq!(denied, 1);
    assert_eq!(
        approvals,
        [(true, aos_harness::agent::GRANTED_REASON.to_owned())]
    );
    assert_eq!(aos_harness::agent::GRANTED_REASON, "granted by --allow-mcp");
    assert!(redacted_results >= 1, "{redacted_results}");

    for (path, bytes) in &every_file_under(state.path()) {
        assert!(!contains(bytes, M6_SECRET), "{}", path.display());
    }
}
