#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use aos_cli::app::SandboxConfig;
use aos_cli::args::SandboxChoice;
use aos_cli::ui::{ProviderDeps, ProviderFactory, UiState, http};
use aos_core::{MicroUsd, ModelRef, ProviderId};
use aos_model::fake::FakeProvider;
use aos_model::{
    ChatResponse, Cost, ModelCapabilities, ModelProvider, Part, SpendLedger, SpendLimit,
    StopReason, Usage,
};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tempfile::TempDir;

const MODEL: &str = "claude-sonnet-5-5";

fn caps() -> ModelCapabilities {
    ModelCapabilities {
        context_window: 200_000,
        max_output: 64_000,
        tool_use: true,
        effort: true,
        prompt_cache: true,
        advisor: true,
        structured_output: true,
        exact_token_count: true,
    }
}

fn mref() -> ModelRef {
    ModelRef::new(ProviderId::new("anthropic").unwrap(), MODEL).unwrap()
}

fn tool(id: &str, name: &str, input: Value) -> aos_model::Result<ChatResponse> {
    Ok(ChatResponse {
        model: mref(),
        parts: vec![Part::ToolCall {
            id: id.into(),
            name: name.into(),
            input,
        }],
        stop: StopReason::ToolUse,
        usage: Usage::default(),
        cost: Cost::Priced(MicroUsd(100)),
    })
}

fn done(text: &str) -> aos_model::Result<ChatResponse> {
    Ok(ChatResponse {
        model: mref(),
        parts: vec![Part::Text { text: text.into() }],
        stop: StopReason::EndTurn,
        usage: Usage::default(),
        cost: Cost::Free,
    })
}

struct Ui {
    base: String,
    token: String,
    port: u16,
    fake: Arc<FakeProvider>,
    work: TempDir,
    _state: TempDir,
    client: reqwest::Client,
}

async fn start(choice: SandboxChoice) -> Ui {
    start_in(choice, tempfile::tempdir().unwrap()).await
}

async fn start_in(choice: SandboxChoice, state: TempDir) -> Ui {
    let work = tempfile::tempdir().unwrap();
    let fake = Arc::new(
        FakeProvider::new(ProviderId::new("anthropic").unwrap(), 1).with_model(MODEL, caps()),
    );
    let shared = fake.clone();
    let factory: ProviderFactory = Arc::new(move || {
        let provider: Arc<dyn ModelProvider> = shared.clone();
        Ok(ProviderDeps {
            provider,
            ledger: Arc::new(SpendLedger::new(SpendLimit {
                cap: MicroUsd(1_000_000),
                max_requests_per_minute: 1_000,
            })),
        })
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let ui = UiState::new(
        state.path().join("events.db"),
        SandboxConfig::new(choice),
        factory,
        port,
    )
    .await
    .unwrap();
    let token = ui.token().to_owned();
    tokio::spawn(http::serve(listener, ui, std::future::pending()));
    Ui {
        base: format!("http://127.0.0.1:{port}"),
        token,
        port,
        fake,
        work,
        _state: state,
        client: reqwest::Client::new(),
    }
}

impl Ui {
    async fn get(&self, path: &str) -> (StatusCode, Value) {
        let r = self
            .client
            .get(format!("{}{path}", self.base))
            .header("x-aos-token", &self.token)
            .send()
            .await
            .unwrap();
        let status = r.status();
        (status, r.json().await.unwrap_or(Value::Null))
    }

    async fn post(&self, path: &str, body: Value) -> (StatusCode, Value) {
        let r = self
            .client
            .post(format!("{}{path}", self.base))
            .header("x-aos-token", &self.token)
            .json(&body)
            .send()
            .await
            .unwrap();
        let status = r.status();
        (status, r.json().await.unwrap_or(Value::Null))
    }

    async fn run(&self, task: &str) -> String {
        let (st, v) = self
            .post(
                "/api/runs",
                json!({"task": task, "workdir": self.work.path()}),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        v["session"].as_str().unwrap().to_owned()
    }

    async fn summary(&self, session: &str) -> Value {
        let (_, list) = self.get("/api/sessions").await;
        list.as_array()
            .unwrap()
            .iter()
            .find(|s| s["session"] == session)
            .cloned()
            .unwrap_or(Value::Null)
    }

    async fn wait_state(&self, session: &str, want: &str) -> Value {
        for _ in 0..200 {
            let s = self.summary(session).await;
            if s["state"] == want {
                return s;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!(
            "session {session} never reached {want}: {}",
            self.summary(session).await
        );
    }

    async fn wait_approvals(&self) -> Vec<Value> {
        for _ in 0..200 {
            let (_, v) = self.get("/api/approvals").await;
            let list = v.as_array().unwrap().clone();
            if !list.is_empty() {
                return list;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("no approval appeared");
    }

    async fn events(&self, session: &str) -> Vec<Value> {
        let (st, v) = self
            .get(&format!("/api/sessions/{session}/events?from=0"))
            .await;
        assert_eq!(st, StatusCode::OK);
        v.as_array().unwrap().clone()
    }
}

fn kind(e: &Value) -> &str {
    e["kind"]["type"].as_str().unwrap()
}

fn read(work: &Path, name: &str) -> String {
    std::fs::read_to_string(work.join(name)).unwrap()
}

#[tokio::test]
async fn api_requires_token_and_local_host() {
    let ui = start(SandboxChoice::None).await;
    let url = format!("{}/api/sessions", ui.base);
    let r = ui.client.get(&url).send().await.unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    let v: Value = r.json().await.unwrap();
    assert!(v["error"].is_string());
    let r = ui
        .client
        .get(&url)
        .header("x-aos-token", "0".repeat(32))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    let r = ui
        .client
        .get(&url)
        .header("x-aos-token", &ui.token)
        .header("host", format!("evil.example:{}", ui.port))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
    let r = ui
        .client
        .get(&url)
        .header("x-aos-token", &ui.token)
        .header("origin", "http://evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
    let r = ui
        .client
        .get(&url)
        .header("x-aos-token", &ui.token)
        .header("origin", format!("http://localhost:{}", ui.port))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert!(r.headers().get("access-control-allow-origin").is_none());
    let r = ui.client.get(format!("{}/", ui.base)).send().await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(r.headers()["cache-control"], "no-store");
    assert!(r.text().await.unwrap().starts_with("<!DOCTYPE html>"));
    let r = ui
        .client
        .get(format!("{}/", ui.base))
        .header("host", "evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
    let (st, cfg) = ui.get("/api/config").await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(cfg["models"], json!([MODEL]));
    assert_eq!(cfg["sandbox"], "none");
    let (st, v) = ui.get("/api/nope").await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert!(v["error"].is_string());
}

#[tokio::test]
async fn run_completes_with_checkpoints() {
    let ui = start(SandboxChoice::None).await;
    ui.fake.push(tool(
        "w1",
        "write_file",
        json!({"path": "a.txt", "content": "v1"}),
    ));
    ui.fake.push(done("wrote it"));
    let (st, _) = ui
        .post("/api/runs", json!({"task": "t", "workdir": "/no/such/dir"}))
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let session = ui.run("write a.txt").await;
    let s = ui.wait_state(&session, "completed").await;
    assert_eq!(s["task"], "write a.txt");
    assert_eq!(s["model"], MODEL);
    assert_eq!(s["cost_micro_usd"], 100);
    assert!(s["parent"].is_null());
    let events = ui.events(&session).await;
    let last = events.last().unwrap();
    assert_eq!(kind(last), "run_ended");
    assert_eq!(last["kind"]["reason"], "completed");
    assert!(events.iter().any(|e| kind(e) == "checkpoint"));
    assert_eq!(read(ui.work.path(), "a.txt"), "v1");
    let (_, tail) = ui
        .get(&format!(
            "/api/sessions/{session}/events?from={}",
            last["seq"]
        ))
        .await;
    assert_eq!(tail.as_array().unwrap().len(), 1);
    let (st, _) = ui
        .post(&format!("/api/sessions/{session}/stop"), json!({}))
        .await;
    assert_eq!(st, StatusCode::CONFLICT);
}

#[tokio::test]
async fn approval_deny_and_stop() {
    let ui = start(SandboxChoice::None).await;
    ui.fake.push(tool(
        "b1",
        "bash",
        json!({"command": "touch pwned && curl x"}),
    ));
    ui.fake.push(done("ok"));
    let first = ui.run("run bash").await;
    let pending = ui.wait_approvals().await;
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0]["session"], first.as_str());
    assert_eq!(pending[0]["call_id"], "b1");
    assert_eq!(pending[0]["tool"], "bash");
    assert_eq!(pending[0]["input"]["command"], "touch pwned && curl x");
    assert_eq!(pending[0]["risk"], "irreversible");
    assert_eq!(pending[0]["reason"], "not in the reversible list: curl");
    assert_eq!(ui.summary(&first).await["state"], "awaiting_approval");
    let (st, _) = ui
        .post(
            &format!("/api/approvals/{first}/nope"),
            json!({"approved": true}),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = ui
        .post(
            &format!("/api/approvals/{first}/b1"),
            json!({"approved": false}),
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    ui.wait_state(&first, "completed").await;
    let events = ui.events(&first).await;
    let fin = events.iter().find(|e| kind(e) == "tool_finished").unwrap();
    assert_eq!(fin["kind"]["is_error"], true);
    assert!(!ui.work.path().join("pwned").exists());

    ui.fake.push(tool(
        "b2",
        "bash",
        json!({"command": "touch pwned && curl x"}),
    ));
    let second = ui.run("run bash again").await;
    ui.wait_approvals().await;
    let (st, _) = ui
        .post(&format!("/api/sessions/{second}/resume"), json!({}))
        .await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = ui
        .post(&format!("/api/sessions/{second}/stop"), json!({}))
        .await;
    assert_eq!(st, StatusCode::ACCEPTED);
    ui.wait_state(&second, "cancelled").await;
    let (_, list) = ui.get("/api/approvals").await;
    assert_eq!(list, json!([]));
    let events = ui.events(&second).await;
    let last = events.last().unwrap();
    assert_eq!(last["kind"]["reason"], "cancelled");
    assert!(!ui.work.path().join("pwned").exists());
}

#[tokio::test]
async fn rollback_restores_file_and_fork_resumes() {
    let ui = start(SandboxChoice::None).await;
    ui.fake.push(tool(
        "w1",
        "write_file",
        json!({"path": "a.txt", "content": "v1"}),
    ));
    ui.fake
        .push(tool("r1", "read_file", json!({"path": "a.txt"})));
    ui.fake.push(tool(
        "w2",
        "write_file",
        json!({"path": "a.txt", "content": "v2"}),
    ));
    ui.fake.push(done("done"));
    let parent = ui.run("write twice").await;
    ui.wait_state(&parent, "completed").await;
    assert_eq!(read(ui.work.path(), "a.txt"), "v2");
    let events = ui.events(&parent).await;
    let fin = events
        .iter()
        .find(|e| kind(e) == "tool_finished" && e["kind"]["call_id"] == "w1")
        .unwrap()["seq"]
        .clone();
    let cp = events
        .iter()
        .find(|e| kind(e) == "checkpoint" && e["kind"]["after_seq"] == fin)
        .unwrap();
    let at_seq = cp["seq"].as_u64().unwrap();

    let (st, _) = ui
        .post(
            &format!("/api/sessions/{parent}/rollback"),
            json!({"at_seq": at_seq - 2}),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, v) = ui
        .post(
            &format!("/api/sessions/{parent}/rollback"),
            json!({"at_seq": at_seq}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert_eq!(read(ui.work.path(), "a.txt"), "v1");
    let child = v["session"].as_str().unwrap().to_owned();
    assert_ne!(child, parent);
    assert!(
        v["changes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["path"] == "a.txt")
    );
    let s = ui.summary(&child).await;
    assert_eq!(s["parent"], parent.as_str());
    assert_eq!(s["state"], "interrupted");
    let forked = ui.events(&child).await;
    assert_eq!(forked.len() as u64, at_seq + 2);
    assert_eq!(kind(forked.last().unwrap()), "forked");

    ui.fake.push(done("resumed"));
    let (st, v) = ui
        .post(&format!("/api/sessions/{child}/resume"), json!({}))
        .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{v}");
    ui.wait_state(&child, "completed").await;
    assert_eq!(read(ui.work.path(), "a.txt"), "v1");
    let (st, _) = ui
        .post(&format!("/api/sessions/{child}/resume"), json!({}))
        .await;
    assert_eq!(st, StatusCode::CONFLICT);
}

fn seq_of(events: &[Value], pred: impl Fn(&Value) -> bool) -> u64 {
    events.iter().find(|e| pred(e)).unwrap()["seq"]
        .as_u64()
        .unwrap()
}

fn completed_ends(events: &[Value]) -> usize {
    events
        .iter()
        .filter(|e| kind(e) == "run_ended" && e["kind"]["reason"] == "completed")
        .count()
}

impl Ui {
    async fn wait_ends(&self, session: &str, n: usize) -> Vec<Value> {
        for _ in 0..200 {
            let events = self.events(session).await;
            if completed_ends(&events) >= n && self.summary(session).await["state"] == "completed" {
                return events;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("session {session} never completed {n} runs");
    }
}

#[tokio::test]
async fn follow_up_continues_completed_session() {
    let ui = start(SandboxChoice::None).await;
    ui.fake.push(tool(
        "w1",
        "write_file",
        json!({"path": "a.txt", "content": "v1"}),
    ));
    ui.fake.push(done("first"));
    let session = ui.run("write a.txt").await;
    ui.wait_state(&session, "completed").await;
    let (st, _) = ui
        .post(
            &format!("/api/sessions/{session}/message"),
            json!({"text": " "}),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    ui.fake.push(done("second"));
    let (st, v) = ui
        .post(
            &format!("/api/sessions/{session}/message"),
            json!({"text": "and now?"}),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{v}");
    let events = ui.wait_ends(&session, 2).await;
    assert_eq!(completed_ends(&events), 2);
    let msg = events.iter().find(|e| kind(e) == "user_message").unwrap();
    assert_eq!(msg["kind"]["text"], "and now?");
    assert_eq!(ui.summary(&session).await["state"], "completed");
    let (st, _) = ui
        .post(&format!("/api/sessions/{session}/resume"), json!({}))
        .await;
    assert_eq!(st, StatusCode::CONFLICT);
}

#[tokio::test]
async fn message_refused_while_running() {
    let ui = start(SandboxChoice::None).await;
    ui.fake
        .push(tool("b1", "bash", json!({"command": "curl x"})));
    let session = ui.run("run bash").await;
    ui.wait_approvals().await;
    let (st, _) = ui
        .post(
            &format!("/api/sessions/{session}/message"),
            json!({"text": "hi"}),
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = ui
        .post(&format!("/api/sessions/{session}/stop"), json!({}))
        .await;
    assert_eq!(st, StatusCode::ACCEPTED);
    ui.wait_state(&session, "cancelled").await;
}

#[tokio::test]
async fn rollback_to_turn_boundary_without_checkpoint_event_at_that_seq() {
    let ui = start(SandboxChoice::None).await;
    ui.fake.push(tool(
        "w1",
        "write_file",
        json!({"path": "a.txt", "content": "v1"}),
    ));
    ui.fake
        .push(tool("r1", "read_file", json!({"path": "a.txt"})));
    ui.fake.push(tool(
        "w2",
        "write_file",
        json!({"path": "a.txt", "content": "v2"}),
    ));
    ui.fake.push(done("done"));
    let parent = ui.run("write twice").await;
    ui.wait_state(&parent, "completed").await;
    assert_eq!(read(ui.work.path(), "a.txt"), "v2");
    let events = ui.events(&parent).await;
    let r1_started = seq_of(&events, |e| {
        kind(e) == "tool_started" && e["kind"]["call_id"] == "r1"
    });
    let r1_done = seq_of(&events, |e| {
        kind(e) == "tool_finished" && e["kind"]["call_id"] == "r1"
    });
    assert!(
        !events
            .iter()
            .any(|e| kind(e) == "checkpoint" && e["kind"]["after_seq"] == r1_done)
    );

    let (st, _) = ui
        .post(
            &format!("/api/sessions/{parent}/rollback"),
            json!({"at_seq": r1_started}),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, v) = ui
        .post(
            &format!("/api/sessions/{parent}/rollback"),
            json!({"at_seq": r1_done}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert_eq!(v["started"], false);
    assert_eq!(read(ui.work.path(), "a.txt"), "v1");
    let child = v["session"].as_str().unwrap().to_owned();
    assert_eq!(ui.events(&child).await.len() as u64, r1_done + 2);

    ui.fake.push(done("resumed"));
    let (st, v) = ui
        .post(&format!("/api/sessions/{child}/resume"), json!({}))
        .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{v}");
    ui.wait_state(&child, "completed").await;
}

#[tokio::test]
async fn rollback_with_text_starts_fork() {
    let ui = start(SandboxChoice::None).await;
    ui.fake.push(tool(
        "w1",
        "write_file",
        json!({"path": "a.txt", "content": "v1"}),
    ));
    ui.fake.push(done("first"));
    let parent = ui.run("write a.txt").await;
    ui.wait_state(&parent, "completed").await;
    ui.fake.push(tool(
        "w2",
        "write_file",
        json!({"path": "b.txt", "content": "b"}),
    ));
    ui.fake.push(done("second"));
    let (st, _) = ui
        .post(
            &format!("/api/sessions/{parent}/message"),
            json!({"text": "change it"}),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED);
    let before = ui.wait_ends(&parent, 2).await;
    assert_eq!(read(ui.work.path(), "b.txt"), "b");
    let first_end = seq_of(&before, |e| {
        kind(e) == "model_responded" && e["kind"]["stop"] == "end_turn"
    });

    let (st, points) = ui
        .get(&format!("/api/sessions/{parent}/rollback-points"))
        .await;
    assert_eq!(st, StatusCode::OK);
    let point = points
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["seq"] == first_end)
        .unwrap();
    assert_eq!(point["needs_message"], true);
    assert!(point["checkpoint"].is_string());

    ui.fake.push(done("third"));
    let (st, v) = ui
        .post(
            &format!("/api/sessions/{parent}/rollback"),
            json!({"at_seq": first_end, "text": "do something else"}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert_eq!(v["started"], true);
    assert!(!ui.work.path().join("b.txt").exists());
    let child = v["session"].as_str().unwrap().to_owned();
    let forked = ui.wait_ends(&child, 1).await;
    assert!(forked.iter().any(|e| kind(e) == "forked"));
    assert_eq!(
        forked.iter().find(|e| kind(e) == "user_message").unwrap()["kind"]["text"],
        "do something else"
    );
    assert_eq!(ui.events(&parent).await, before);
    assert_eq!(read(ui.work.path(), "a.txt"), "v1");
}

#[tokio::test]
async fn rollback_plan_matches_rollback() {
    let ui = start(SandboxChoice::None).await;
    ui.fake.push(tool(
        "w1",
        "write_file",
        json!({"path": "a.txt", "content": "v1"}),
    ));
    ui.fake.push(tool(
        "w2",
        "write_file",
        json!({"path": "b.txt", "content": "b"}),
    ));
    ui.fake.push(done("done"));
    let parent = ui.run("write two files").await;
    ui.wait_state(&parent, "completed").await;
    let events = ui.events(&parent).await;
    let w1_done = seq_of(&events, |e| {
        kind(e) == "tool_finished" && e["kind"]["call_id"] == "w1"
    });
    let (st, _) = ui
        .get(&format!(
            "/api/sessions/{parent}/rollback-plan?at_seq={}",
            w1_done - 1
        ))
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, plan) = ui
        .get(&format!(
            "/api/sessions/{parent}/rollback-plan?at_seq={w1_done}"
        ))
        .await;
    assert_eq!(st, StatusCode::OK, "{plan}");
    assert!(ui.work.path().join("b.txt").exists());
    assert!(
        plan["changes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["path"] == "b.txt")
    );
    let (st, v) = ui
        .post(
            &format!("/api/sessions/{parent}/rollback"),
            json!({"at_seq": w1_done}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert_eq!(v["changes"], plan["changes"]);
    assert!(!ui.work.path().join("b.txt").exists());
    assert_eq!(read(ui.work.path(), "a.txt"), "v1");
}

#[tokio::test]
async fn solve_plans_runs_verifies_and_reports() {
    let ui = start(SandboxChoice::None).await;
    let plan = json!({"nodes": [{
        "id": "a", "title": "make a", "goal": "write a.txt", "acceptance": ["a.txt exists"],
        "verify": ["test -f a.txt"], "complexity": 1, "risk": "low", "deps": []
    }]});
    ui.fake.push(done(&plan.to_string()));
    ui.fake.push(tool(
        "w1",
        "write_file",
        json!({"path": "a.txt", "content": "x"}),
    ));
    ui.fake.push(done("written"));
    let (st, _) = ui
        .post(
            "/api/solve",
            json!({"text": " ", "workdir": ui.work.path()}),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, v) = ui
        .post(
            "/api/solve",
            json!({"text": "make a.txt", "workdir": ui.work.path(), "planner_model": MODEL, "judge": "none"}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let id = v["request"].as_str().unwrap().to_owned();
    let mut outcome = Value::Null;
    for _ in 0..400 {
        let (st, o) = ui.get(&format!("/api/requests/{id}")).await;
        assert_eq!(st, StatusCode::OK, "{o}");
        if o["status"] != "planning" && o["status"] != "running" {
            outcome = o;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(outcome["status"], "verified", "{outcome}");
    assert_eq!(outcome["verified"], true);
    assert_eq!(outcome["nodes"][0]["attempts"][0]["model"], MODEL);
    assert_eq!(read(ui.work.path(), "a.txt"), "x");
    let kinds: Vec<String> = ui
        .events(&id)
        .await
        .iter()
        .map(|e| kind(e).to_owned())
        .collect();
    assert_eq!(
        kinds,
        [
            "request_received",
            "planned",
            "node_routed",
            "context_assembled",
            "verified",
            "attempt_recorded",
            "run_ended"
        ]
    );
    let s = ui.wait_state(&id, "completed").await;
    assert_eq!(s["task"], "make a.txt");
    let (st, _) = ui.get("/api/requests/nope").await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

impl Ui {
    async fn solve_file(&self, name: &str) -> (String, Value) {
        let plan = json!({"nodes": [{
            "id": "a", "title": "make file", "goal": "write it", "acceptance": ["file exists"],
            "verify": [format!("test -f {name}")], "complexity": 1, "risk": "low", "deps": []
        }]});
        self.fake.push(done(&plan.to_string()));
        self.fake.push(tool(
            "w1",
            "write_file",
            json!({"path": name, "content": "x"}),
        ));
        self.fake.push(done("written"));
        let (st, v) = self
            .post(
                "/api/solve",
                json!({"text": format!("make {name}"), "workdir": self.work.path(), "planner_model": MODEL, "judge": "none"}),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        let id = v["request"].as_str().unwrap().to_owned();
        for _ in 0..400 {
            let (st, o) = self.get(&format!("/api/requests/{id}")).await;
            assert_eq!(st, StatusCode::OK, "{o}");
            if o["status"] != "planning" && o["status"] != "running" {
                self.wait_state(&id, "completed").await;
                return (id, o);
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("request {id} never finished");
    }

    fn restart(self) -> impl std::future::Future<Output = Ui> {
        start_in(SandboxChoice::None, self._state)
    }
}

#[tokio::test]
async fn request_outcome_survives_a_restart() {
    let ui = start(SandboxChoice::None).await;
    let (id, live) = ui.solve_file("a.txt").await;
    assert_eq!(live["verified"], true, "{live}");
    let ui = ui.restart().await;
    let (st, rebuilt) = ui.get(&format!("/api/requests/{id}")).await;
    assert_eq!(st, StatusCode::OK, "{rebuilt}");
    assert_eq!(rebuilt, live);
}

#[tokio::test]
async fn requests_list_newest_first_and_skips_plain_sessions() {
    let ui = start(SandboxChoice::None).await;
    ui.fake.push(done("ok"));
    let plain = ui.run("just a run").await;
    ui.wait_state(&plain, "completed").await;
    let (first, _) = ui.solve_file("a.txt").await;
    tokio::time::sleep(Duration::from_millis(5)).await;
    let (second, outcome) = ui.solve_file("b.txt").await;
    let ui = ui.restart().await;
    let (st, list) = ui.get("/api/requests").await;
    assert_eq!(st, StatusCode::OK, "{list}");
    let list = list.as_array().unwrap();
    let ids: Vec<&str> = list.iter().map(|r| r["id"].as_str().unwrap()).collect();
    assert_eq!(ids, [second.as_str(), first.as_str()]);
    assert_eq!(list[0]["text"], "make b.txt");
    assert_eq!(list[0]["status"], "verified");
    assert_eq!(list[0]["verified"], true);
    assert_eq!(list[0]["cost"], outcome["cost"]);
    assert!(
        list[0]["started_at_unix_ms"].as_i64().unwrap()
            >= list[1]["started_at_unix_ms"].as_i64().unwrap()
    );
    let (st, _) = ui.get(&format!("/api/requests/{plain}")).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn unknown_request_is_404_and_list_needs_token() {
    let ui = start(SandboxChoice::None).await;
    let (st, list) = ui.get("/api/requests").await;
    assert_eq!((st, list), (StatusCode::OK, json!([])));
    let (st, _) = ui.get("/api/requests/missing").await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let r = ui
        .client
        .get(format!("{}/api/requests", ui.base))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn stats_route_returns_buckets_and_needs_the_token() {
    let state = tempfile::tempdir().unwrap();
    let log = aos_store::SqliteEventLog::open(&state.path().join("events.db"))
        .await
        .unwrap();
    let events: Vec<aos_core::Event> = (0..3u64)
        .map(|seq| aos_core::Event {
            session: aos_core::SessionId::new("req").unwrap(),
            seq,
            at_unix_ms: 1,
            node: None,
            kind: serde_json::from_value(json!({
                "type": "attempt_recorded",
                "session": "req-n-1",
                "model": "claude-haiku-5-5",
                "effort": "low",
                "passed": seq != 0,
                "cost": 1000,
                "kind": "rust-fn",
                "complexity": 2
            }))
            .unwrap(),
        })
        .collect();
    aos_store::EventLog::append(&log, events).await.unwrap();
    drop(log);
    let ui = start_in(SandboxChoice::None, state).await;
    let (status, v) = ui.get("/api/stats").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(v["buckets"][0]["kind"], "rust-fn");
    assert_eq!(v["buckets"][0]["n"], 3);
    assert_eq!(v["buckets"][0]["rung"]["tier"], "haiku");
    assert_eq!(v["buckets"][0]["mean_cost"], 1000);
    assert_eq!(v["picks"][0]["source"], "policy");
    let r = ui
        .client
        .get(format!("{}/api/stats", ui.base))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
}

struct Message {
    id: Option<String>,
    event: String,
    data: Value,
}

fn parse_messages(text: &str) -> Vec<Message> {
    text.split("\n\n")
        .filter(|block| block.lines().any(|l| l.starts_with("event:")))
        .map(|block| {
            let field = |name: &str| {
                block
                    .lines()
                    .find_map(|l| l.strip_prefix(name))
                    .map(|v| v.trim().to_owned())
            };
            Message {
                id: field("id:"),
                event: field("event:").unwrap(),
                data: serde_json::from_str(&field("data:").unwrap()).unwrap(),
            }
        })
        .collect()
}

impl Ui {
    fn open(&self, path: &str, last_event_id: Option<&str>) -> reqwest::RequestBuilder {
        let r = self
            .client
            .get(format!("{}{path}", self.base))
            .header("x-aos-token", &self.token);
        match last_event_id {
            Some(id) => r.header("last-event-id", id),
            None => r,
        }
    }

    async fn drain(mut r: reqwest::Response, until_end: bool) -> String {
        let mut text = String::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while tokio::time::Instant::now() < deadline {
            if until_end && text.contains("event: end") && text.ends_with("\n\n") {
                return text;
            }
            let chunk = tokio::time::timeout(Duration::from_secs(10), r.chunk())
                .await
                .unwrap()
                .unwrap();
            match chunk {
                Some(c) => text.push_str(std::str::from_utf8(&c).unwrap()),
                None => return text,
            }
        }
        panic!("stream did not finish: {text}");
    }
}

async fn finished(ui: &Ui) -> (String, Vec<Value>) {
    ui.fake.push(tool(
        "w1",
        "write_file",
        json!({"path": "a.txt", "content": "v1"}),
    ));
    ui.fake.push(done("wrote it"));
    let session = ui.run("write a.txt").await;
    ui.wait_state(&session, "completed").await;
    let events = ui.events(&session).await;
    (session, events)
}

async fn read_stream(ui: &Ui, path: &str, last_event_id: Option<&str>) -> (String, Vec<Message>) {
    let r = ui.open(path, last_event_id).send().await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(r.headers()["content-type"], "text/event-stream");
    assert_eq!(r.headers()["cache-control"], "no-store");
    let text = Ui::drain(r, false).await;
    let messages = parse_messages(&text);
    (text, messages)
}

#[tokio::test]
async fn stream_of_a_finished_session_replays_then_ends() {
    let ui = start(SandboxChoice::None).await;
    let (session, events) = finished(&ui).await;
    let (_, messages) = read_stream(&ui, &format!("/api/sessions/{session}/stream"), None).await;
    let (end, replay) = messages.split_last().unwrap();
    assert_eq!(replay.len(), events.len());
    for (m, e) in replay.iter().zip(&events) {
        assert_eq!(m.event, "event");
        assert_eq!(m.id.as_deref(), Some(e["seq"].to_string().as_str()));
        assert_eq!(&m.data, e);
    }
    assert_eq!(end.event, "end");
    assert_eq!(end.data, json!({"state": "completed"}));
}

#[tokio::test]
async fn stream_from_and_last_event_id_skip_earlier_events() {
    let ui = start(SandboxChoice::None).await;
    let (session, events) = finished(&ui).await;
    let path = format!("/api/sessions/{session}/stream");
    let last = events.len() - 1;

    let (_, messages) = read_stream(&ui, &format!("{path}?from=2"), None).await;
    let seqs: Vec<u64> = messages
        .iter()
        .filter(|m| m.event == "event")
        .map(|m| m.data["seq"].as_u64().unwrap())
        .collect();
    assert_eq!(seqs, (2..=last as u64).collect::<Vec<_>>());

    let (_, messages) = read_stream(&ui, &path, Some("3")).await;
    assert_eq!(messages.first().unwrap().data["seq"], 4);
    assert_eq!(messages.len(), events.len() - 4 + 1);

    let (_, messages) = read_stream(&ui, &format!("{path}?from=6"), Some("3")).await;
    assert_eq!(messages.first().unwrap().data["seq"], 6);

    let (_, messages) = read_stream(&ui, &path, Some(&last.to_string())).await;
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].event, "end");
}

#[tokio::test]
async fn stream_delivers_events_appended_while_open() {
    let ui = start(SandboxChoice::None).await;
    ui.fake.push(tool(
        "b1",
        "bash",
        json!({"command": "touch pwned && curl x"}),
    ));
    ui.fake.push(done("ok"));
    let session = ui.run("run bash").await;
    ui.wait_approvals().await;
    let before = ui.events(&session).await.len();
    let r = ui
        .open(&format!("/api/sessions/{session}/stream"), None)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let reader = tokio::spawn(Ui::drain(r, true));
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(!reader.is_finished());
    let (st, _) = ui
        .post(
            &format!("/api/approvals/{session}/b1"),
            json!({"approved": false}),
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let text = reader.await.unwrap();
    let messages = parse_messages(&text);
    let all = ui.events(&session).await;
    assert!(all.len() > before);
    let (end, replay) = messages.split_last().unwrap();
    assert_eq!(replay.len(), all.len());
    assert_eq!(replay.last().unwrap().data["kind"]["type"], "run_ended");
    assert_eq!(end.event, "end");
    assert_eq!(end.data, json!({"state": "completed"}));
}

#[tokio::test]
async fn stream_needs_token_and_known_session() {
    let ui = start(SandboxChoice::None).await;
    let (session, _) = finished(&ui).await;
    let r = ui
        .client
        .get(format!("{}/api/sessions/{session}/stream", ui.base))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    let r = ui
        .client
        .get(format!(
            "{}/api/sessions/{session}/stream?token={}",
            ui.base, ui.token
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    let r = ui
        .open("/api/sessions/nope-nothing/stream", None)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::NOT_FOUND);
    let v: Value = r.json().await.unwrap();
    assert!(v["error"].is_string());
}

#[tokio::test]
async fn follow_up_message_runs_a_new_round_of_an_ended_request() {
    let ui = start(SandboxChoice::None).await;
    let (id, first) = ui.solve_file("a.txt").await;
    assert_eq!(first["verified"], true, "{first}");
    let path = format!("/api/requests/{id}/message");
    let (st, v) = ui.post(&path, json!({"text": "  "})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    let (st, _) = ui
        .post("/api/requests/nope/message", json!({"text": "more"}))
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let plan = json!({"nodes": [{
        "id": "b", "title": "make b", "goal": "write b.txt", "acceptance": ["b.txt exists"],
        "verify": ["test -f a.txt && test -f b.txt"], "complexity": 1, "risk": "low", "deps": ["a"]
    }]});
    ui.fake.push(done(&plan.to_string()));
    ui.fake.push(tool(
        "w2",
        "write_file",
        json!({"path": "b.txt", "content": "y"}),
    ));
    ui.fake.push(done("written"));
    let (st, v) = ui
        .post(
            &path,
            json!({"text": "also make b.txt", "planner_model": MODEL, "judge": "none"}),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{v}");
    assert_eq!(v["request"], id.as_str());
    let mut outcome = Value::Null;
    for _ in 0..400 {
        let (st, o) = ui.get(&format!("/api/requests/{id}")).await;
        assert_eq!(st, StatusCode::OK, "{o}");
        if o["nodes"].as_array().map_or(0, Vec::len) == 2
            && o["status"] != "planning"
            && o["status"] != "running"
        {
            outcome = o;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(outcome["status"], "verified", "{outcome}");
    assert_eq!(outcome["verified"], true);
    assert_eq!(
        outcome["nodes"][1]["attempts"][0]["session"],
        format!("{id}-b-1")
    );
    assert_eq!(read(ui.work.path(), "b.txt"), "y");
    ui.wait_state(&id, "completed").await;
    let events = ui.events(&id).await;
    let kinds: Vec<&str> = events.iter().map(kind).collect();
    assert_eq!(kinds.iter().filter(|k| **k == "planned").count(), 2);
    assert_eq!(kinds.iter().filter(|k| **k == "run_ended").count(), 2);
    assert!(kinds.contains(&"follow_up_received"));
    assert!(events.iter().enumerate().all(|(i, e)| e["seq"] == i as u64));
    let ui = ui.restart().await;
    let (_, rebuilt) = ui.get(&format!("/api/requests/{id}")).await;
    assert_eq!(rebuilt, outcome);
}

#[tokio::test]
async fn follow_up_message_refused_while_the_request_runs() {
    let ui = start(SandboxChoice::None).await;
    let plan = json!({"nodes": [{
        "id": "a", "title": "net", "goal": "fetch", "acceptance": ["fetched"],
        "verify": ["true"], "complexity": 1, "risk": "low", "deps": []
    }]});
    ui.fake.push(done(&plan.to_string()));
    ui.fake
        .push(tool("b1", "bash", json!({"command": "curl x"})));
    let (st, v) = ui
        .post(
            "/api/solve",
            json!({"text": "fetch", "workdir": ui.work.path(), "planner_model": MODEL, "judge": "none"}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let id = v["request"].as_str().unwrap().to_owned();
    ui.wait_approvals().await;
    let (st, _) = ui
        .post(
            &format!("/api/requests/{id}/message"),
            json!({"text": "more"}),
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = ui
        .post(&format!("/api/sessions/{id}/stop"), json!({}))
        .await;
    assert_eq!(st, StatusCode::ACCEPTED);
    ui.wait_state(&id, "cancelled").await;
}

#[tokio::test]
async fn solve_rejects_a_malformed_grant() {
    let ui = start(SandboxChoice::None).await;
    let (st, v) = ui
        .post(
            "/api/solve",
            json!({"text": "x", "workdir": ui.work.path(), "judge": "none", "allow_mcp": ["no-slash"]}),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    assert!(
        v.to_string().contains("--allow-mcp needs SERVER/TOOL"),
        "{v}"
    );
    assert!(ui.fake.requests().is_empty());
}

#[tokio::test]
async fn solve_and_follow_up_reject_parallel_out_of_range() {
    let ui = start(SandboxChoice::None).await;
    for bad in [0, 9] {
        let (st, v) = ui
            .post(
                "/api/solve",
                json!({"text": "x", "workdir": ui.work.path(), "judge": "none", "parallel": bad}),
            )
            .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
        assert!(v.to_string().contains("parallel must be 1..=8"), "{v}");
        let (st, v) = ui
            .post(
                "/api/requests/nope/message",
                json!({"text": "more", "parallel": bad}),
            )
            .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    }
    assert!(ui.fake.requests().is_empty());
    let on: aos_cli::ui::SolveRequest =
        serde_json::from_value(json!({"text": "x", "workdir": "/w", "parallel": 4})).unwrap();
    assert_eq!(on.parallel, 4);
    let follow: aos_cli::ui::FollowUpRequest =
        serde_json::from_value(json!({"text": "x"})).unwrap();
    assert_eq!(follow.parallel, 1);
}

#[test]
fn solve_and_follow_up_bodies_default_context_on() {
    let on: aos_cli::ui::SolveRequest =
        serde_json::from_value(json!({"text": "x", "workdir": "/w"})).unwrap();
    assert!(on.context && on.librarian);
    assert_eq!(on.parallel, 1);
    let off: aos_cli::ui::SolveRequest =
        serde_json::from_value(json!({"text": "x", "workdir": "/w", "context": false})).unwrap();
    assert!(!off.context && off.librarian);
    let follow: aos_cli::ui::FollowUpRequest =
        serde_json::from_value(json!({"text": "x"})).unwrap();
    assert!(follow.context && follow.librarian);
    let quiet: aos_cli::ui::SolveRequest =
        serde_json::from_value(json!({"text": "x", "workdir": "/w", "librarian": false})).unwrap();
    assert!(quiet.context && !quiet.librarian);
    let quiet: aos_cli::ui::FollowUpRequest =
        serde_json::from_value(json!({"text": "x", "librarian": false})).unwrap();
    assert!(!quiet.librarian);
    assert!(on.allow_mcp.is_empty() && on.allow_net.is_empty());
    assert!(follow.allow_mcp.is_empty() && follow.allow_net.is_empty());
    let granted: aos_cli::ui::SolveRequest = serde_json::from_value(json!({
        "text": "x", "workdir": "/w",
        "allow_mcp": ["github/search_code"], "allow_net": ["crates.io"]
    }))
    .unwrap();
    assert_eq!(granted.allow_mcp, ["github/search_code"]);
    assert_eq!(granted.allow_net, ["crates.io"]);
}

fn kb_markdown(id: &str, summary: &str) -> String {
    format!(
        "---\nid: {id}\ntype: gotcha\ntitle: {id}\nsummary: {summary}\ntags: [lesson]\nrelated: []\nsources: [src/lib.rs]\nstatus: active\nconfidence: inferred\nlast_verified: 2026-12-13@abc1234\n---\n# {id}\n\nBody of {id} about zebras.\n"
    )
}

async fn kb_ui() -> (Ui, std::path::PathBuf, std::path::PathBuf) {
    let ui = start(SandboxChoice::None).await;
    let work = ui.work.path().canonicalize().unwrap();
    std::fs::create_dir_all(work.join("kb")).unwrap();
    std::fs::write(
        work.join("kb/repo-fact.md"),
        kb_markdown("repo-fact", "a fact from the repository"),
    )
    .unwrap();
    let db = ui._state.path().join("events.db");
    let learned = aos_cli::kbview::learned_dir_for(&work, &db).unwrap();
    std::fs::create_dir_all(&learned).unwrap();
    let kb = aos_kb::DirKb::open(vec![aos_kb::KbRoot {
        path: learned.clone(),
        writable: true,
    }])
    .unwrap();
    let id = aos_kb::KnowledgeBase::propose(
        &kb,
        aos_kb::KbProposal {
            path: "gotchas/learned-fact.md".into(),
            markdown: kb_markdown("learned-fact", "a learned fact"),
        },
    )
    .await
    .unwrap();
    aos_kb::KnowledgeBase::commit(&kb, &id).await.unwrap();
    (ui, work, learned)
}

async fn get_query(ui: &Ui, path: &str, query: &[(&str, &str)]) -> (StatusCode, Value) {
    let url = reqwest::Url::parse_with_params(&format!("{}{path}", ui.base), query).unwrap();
    let r = ui
        .client
        .get(url)
        .header("x-aos-token", &ui.token)
        .send()
        .await
        .unwrap();
    let status = r.status();
    (status, r.json().await.unwrap_or(Value::Null))
}

#[tokio::test]
async fn kb_routes_list_search_and_show_entries() {
    let (ui, work, learned) = kb_ui().await;
    let w = work.to_str().unwrap();
    let (st, v) = get_query(&ui, "/api/kb", &[("workdir", w)]).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["learned_dir"], learned.to_str().unwrap());
    let entries = v["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["id"], "repo-fact");
    assert_eq!(entries[0]["root"], "repo");
    assert_eq!(entries[0]["type"], "gotcha");
    assert_eq!(entries[0]["status"], "active");
    assert_eq!(entries[0]["last_verified"], "2026-12-13@abc1234");
    assert_eq!(entries[0]["tags"], json!(["lesson"]));
    assert_eq!(entries[1]["id"], "learned-fact");
    assert_eq!(entries[1]["root"], "learned");

    let (st, v) = get_query(
        &ui,
        "/api/kb/search",
        &[("workdir", w), ("q", "zebras"), ("limit", "1")],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v.as_array().unwrap().len(), 1);
    assert!(v[0]["score"].as_f64().unwrap() > 0.0);
    assert!(v[0]["summary"].is_string());
    let (_, v) = get_query(&ui, "/api/kb/search", &[("workdir", w), ("q", "learned")]).await;
    assert_eq!(v[0]["id"], "learned-fact");
    assert_eq!(v[0]["root"], "learned");

    let (st, v) = get_query(
        &ui,
        "/api/kb/entry",
        &[("workdir", w), ("id", "learned-fact")],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["id"], "learned-fact");
    assert_eq!(v["root"], "learned");
    assert_eq!(
        v["path"],
        learned.join("gotchas/learned-fact.md").to_str().unwrap()
    );
    assert_eq!(
        v["markdown"].as_str().unwrap(),
        kb_markdown("learned-fact", "a learned fact")
    );
}

#[tokio::test]
async fn kb_routes_reject_bad_workdir_and_unknown_ids() {
    let (ui, work, _) = kb_ui().await;
    let w = work.to_str().unwrap();
    let missing = work.join("nope");
    let missing = missing.to_str().unwrap();
    for (path, query) in [
        ("/api/kb", vec![("workdir", missing)]),
        ("/api/kb/search", vec![("workdir", missing), ("q", "x")]),
        ("/api/kb/entry", vec![("workdir", missing), ("id", "x")]),
    ] {
        let (st, v) = get_query(&ui, path, &query).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{path}: {v}");
    }
    let state_dir = ui._state.path().to_str().unwrap();
    let (st, _) = get_query(&ui, "/api/kb", &[("workdir", state_dir)]).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = get_query(&ui, "/api/kb", &[]).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = get_query(&ui, "/api/kb/search", &[("workdir", w)]).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, v) = get_query(&ui, "/api/kb/entry", &[("workdir", w), ("id", "ghost")]).await;
    assert_eq!(st, StatusCode::NOT_FOUND, "{v}");
}

#[tokio::test]
async fn kb_routes_need_the_token_and_are_read_only() {
    let (ui, work, _) = kb_ui().await;
    let w = work.to_str().unwrap();
    for path in ["/api/kb", "/api/kb/search", "/api/kb/entry"] {
        let url = reqwest::Url::parse_with_params(
            &format!("{}{path}", ui.base),
            [("workdir", w), ("q", "x"), ("id", "x")],
        )
        .unwrap();
        let r = ui.client.get(url).send().await.unwrap();
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED, "{path}");
    }
    let (st, _) = ui.post("/api/kb", json!({})).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn kb_listing_of_a_fresh_workdir_is_empty() {
    let ui = start(SandboxChoice::None).await;
    let w = ui.work.path().to_str().unwrap().to_owned();
    let (st, v) = get_query(&ui, "/api/kb", &[("workdir", &w)]).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["entries"], json!([]));
    assert!(!ui._state.path().join("kb").exists());
}
