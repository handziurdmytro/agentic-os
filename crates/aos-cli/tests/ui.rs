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
    let work = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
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
    ui.fake
        .push(tool("b1", "bash", json!({"command": "touch pwned"})));
    ui.fake.push(done("ok"));
    let first = ui.run("run bash").await;
    let pending = ui.wait_approvals().await;
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0]["session"], first.as_str());
    assert_eq!(pending[0]["call_id"], "b1");
    assert_eq!(pending[0]["tool"], "bash");
    assert_eq!(pending[0]["input"]["command"], "touch pwned");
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

    ui.fake
        .push(tool("b2", "bash", json!({"command": "touch pwned"})));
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
            json!({"at_seq": at_seq - 1}),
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
