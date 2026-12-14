#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aos_bus::{Bus, BusConfig, BusMessage, Delivery, InMemoryBus};
use aos_core::{
    BoxFuture, Capability, CapabilitySet, EventKind, MicroUsd, ModelRef, ProviderId, RequestId,
};
use aos_harness::approval::DenyAll;
use aos_harness::{AgentLoop, CancelToken};
use aos_kernel::{
    AttemptEnv, AttemptJob, BusRunner, KernelDeps, LocalKernel, LocalRunner, RemoteTools,
    SessionToken, SolveOpts, SolveStatus, TokenIssuer, Worker, WorkerConfig, WorktreeDeps,
};
use aos_mcp::token::now_unix;
use aos_mcp::{
    AuthConfig, EnvCredentialProxy, Gateway, GatewayClient, GatewayKey, McpConfig, McpServers,
    ServerConfig, SessionClaims,
};
use aos_model::fake::FakeProvider;
use aos_model::{
    ChatResponse, Cost, ModelCapabilities, ModelProvider, Part, SpendLedger, SpendLimit,
    StopReason, Usage,
};
use aos_planner::LlmPlanner;
use aos_router::PolicyRouter;
use aos_sandbox::{Confinement, LocalSandbox, Sandbox, SandboxSpec};
use aos_store::{EventIndex, EventLog, MemoryEventLog};
use aos_tools::{ToolContext, ToolSet};
use aos_verify::CommandVerifier;
use serde_json::json;

const SECRET: &str = "tok-kernel-gateway-fake-5555/q+r=s";
const MARKER: &str = "[redacted:FAKE_SECRET]";
const KEY: &str = "fake-kernel-gateway-key-0123456789abcdef";

fn pid() -> ProviderId {
    ProviderId::new("fake").unwrap()
}

fn caps() -> ModelCapabilities {
    ModelCapabilities {
        context_window: 1_000_000,
        max_output: 128_000,
        tool_use: true,
        effort: true,
        prompt_cache: true,
        advisor: true,
        structured_output: true,
        exact_token_count: true,
    }
}

fn reply(parts: Vec<Part>, stop: StopReason) -> aos_model::Result<ChatResponse> {
    Ok(ChatResponse {
        model: ModelRef::new(pid(), "claude-haiku-5-5").unwrap(),
        parts,
        stop,
        usage: Usage::default(),
        cost: Cost::Priced(MicroUsd(0)),
    })
}

fn git(dir: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[derive(Default)]
struct Tap {
    inner: Option<InMemoryBus>,
    payloads: Mutex<Vec<String>>,
}

impl Bus for Tap {
    fn publish(&self, message: BusMessage) -> BoxFuture<'_, aos_bus::Result<()>> {
        self.payloads
            .lock()
            .unwrap()
            .push(String::from_utf8_lossy(&message.payload).into_owned());
        self.inner.as_ref().unwrap().publish(message)
    }

    fn pull<'a>(
        &'a self,
        subject: &'a str,
        max: usize,
        lease: Duration,
    ) -> BoxFuture<'a, aos_bus::Result<Vec<Delivery>>> {
        self.inner.as_ref().unwrap().pull(subject, max, lease)
    }

    fn ack<'a>(&'a self, delivery_id: &'a str) -> BoxFuture<'a, aos_bus::Result<()>> {
        self.inner.as_ref().unwrap().ack(delivery_id)
    }

    fn nak<'a>(
        &'a self,
        delivery_id: &'a str,
        delay: Duration,
    ) -> BoxFuture<'a, aos_bus::Result<()>> {
        self.inner.as_ref().unwrap().nak(delivery_id, delay)
    }

    fn extend<'a>(&'a self, delivery_id: &'a str) -> BoxFuture<'a, aos_bus::Result<()>> {
        self.inner.as_ref().unwrap().extend(delivery_id)
    }
}

async fn gateway() -> (String, tokio::sync::oneshot::Sender<()>) {
    let mut server = ServerConfig::stdio(
        "bash",
        vec![
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../aos-mcp/tests/fixtures/fake_server.sh"
            )
            .to_owned(),
            "extra".to_owned(),
        ],
    );
    server.env = vec!["PATH".to_owned()];
    server.timeout_secs = 5;
    server.auth = Some(AuthConfig {
        secret_env: vec!["FAKE_SECRET".to_owned()],
        ..AuthConfig::default()
    });
    let config = McpConfig {
        servers: BTreeMap::from([("fake".to_owned(), server)]),
    };
    let proxy =
        EnvCredentialProxy::from_lookup(|k| (k == "FAKE_SECRET").then(|| SECRET.to_owned()));
    let servers = McpServers::connect_with(&config, &proxy).await;
    assert!(!servers.any_failed(), "{:?}", servers.servers());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let gw = Gateway::new(GatewayKey::new(KEY).unwrap(), Arc::new(servers));
    tokio::spawn(aos_mcp::gateway::serve(listener, gw, async {
        let _ = rx.await;
    }));
    (url, tx)
}

fn remote_tools(url: String) -> RemoteTools {
    Arc::new(move |token: SessionToken| {
        let url = url.clone();
        Box::pin(async move {
            let client = GatewayClient::new(&url, token.as_str()).map_err(|e| e.to_string())?;
            Arc::new(client).tools().await.map_err(|e| e.to_string())
        })
    })
}

fn issuer(issued: Arc<Mutex<Vec<String>>>) -> TokenIssuer {
    let key = GatewayKey::new(KEY).unwrap();
    Arc::new(move |job: &AttemptJob| {
        let claims = SessionClaims::new(
            job.key.request.clone(),
            job.key.node.clone(),
            job.key.attempt,
            &job.granted,
            now_unix() + 60,
        );
        if claims.grants.is_empty() {
            return Ok(None);
        }
        let token = key.issue(&claims).map_err(|e| e.to_string())?;
        issued.lock().unwrap().push(token.clone());
        Ok(Some(SessionToken::new(token)))
    })
}

#[tokio::test]
async fn a_distributed_node_calls_a_granted_mcp_tool_through_the_gateway() {
    let (url, _stop) = gateway().await;
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q"]);
    std::fs::write(repo.path().join("README"), "base\n").unwrap();
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-q", "-m", "base"]);
    let workdir = repo.path().canonicalize().unwrap();
    let state = tempfile::tempdir().unwrap();

    let mut fake = FakeProvider::new(pid(), 10);
    for model in [
        "claude-haiku-5-5",
        "claude-sonnet-5-5",
        "claude-opus-5-5",
        "claude-fable-5-2",
    ] {
        fake = fake.with_model(model, caps());
    }
    let plan = json!({"nodes": [{
        "id": "a", "title": "node a", "goal": "look it up", "acceptance": ["done"],
        "verify": ["true"], "complexity": 1, "risk": "low", "deps": [], "write": []
    }]});
    fake.push(reply(
        vec![Part::Text {
            text: plan.to_string(),
        }],
        StopReason::EndTurn,
    ));
    fake.push(reply(
        vec![Part::ToolCall {
            id: "call-1".into(),
            name: "mcp__fake__secret".into(),
            input: json!({}),
        }],
        StopReason::ToolUse,
    ));
    fake.push(reply(
        vec![Part::Text {
            text: "done".into(),
        }],
        StopReason::EndTurn,
    ));
    let fake = Arc::new(fake);
    let provider: Arc<dyn ModelProvider> = fake.clone();

    let memory = Arc::new(MemoryEventLog::default());
    let log: Arc<dyn EventLog> = memory.clone();
    let tap = Arc::new(Tap {
        inner: Some(InMemoryBus::new(BusConfig::default())),
        payloads: Mutex::new(Vec::new()),
    });
    let bus: Arc<dyn Bus> = tap.clone();
    let spec = SandboxSpec {
        repo: workdir.clone(),
        base_rev: None,
        confinement: Confinement::None,
        network: false,
        max_memory_bytes: None,
        worktree: None,
    };
    let sandbox = Arc::new(LocalSandbox::default());
    let id = sandbox.create(spec.clone()).await.unwrap();
    let ledger = Arc::new(SpendLedger::new(SpendLimit {
        cap: MicroUsd(5_000_000),
        max_requests_per_minute: 1000,
    }));

    let agent_provider = provider.clone();
    let agent_log = log.clone();
    let agents: aos_kernel::AgentFactory = Arc::new(move |env: &AttemptEnv<'_>| {
        Ok(AgentLoop::new(
            agent_provider.clone(),
            agent_log.clone(),
            ToolSet::new(env.tools.to_vec()).map_err(|e| e.to_string())?,
            Arc::new(DenyAll),
            ToolContext {
                sandbox: env.sandbox.clone(),
                root: env.root.to_path_buf(),
                caps: None,
            },
        ))
    });
    let runner = LocalRunner::new(
        log.clone(),
        Arc::new(CommandVerifier::new(sandbox.clone())),
        agents,
        WorktreeDeps {
            sandbox: sandbox.clone(),
            spec: spec.clone(),
            dir: state.path().join("jobs"),
        },
        ledger.clone(),
    )
    .named("w1")
    .with_remote_tools(remote_tools(url));
    let worker = Worker::new(
        bus.clone(),
        runner,
        WorkerConfig {
            poll: Duration::from_millis(10),
            ..WorkerConfig::default()
        },
    );
    let stop = CancelToken::default();
    let worker_stop = stop.clone();
    let worker_task = tokio::spawn(async move { worker.run(worker_stop).await });

    let issued = Arc::new(Mutex::new(Vec::new()));
    let kernel = LocalKernel::new(KernelDeps {
        planner: Arc::new(LlmPlanner::new(provider.clone()).unwrap()),
        router: Arc::new(PolicyRouter::new(|_| true, |_, _| false)),
        verifier: Arc::new(CommandVerifier::new(sandbox.clone())),
        sandbox: id,
        log: log.clone(),
        ledger,
        provider: pid(),
        pricing: None,
        agents: Arc::new(|_: &AttemptEnv<'_>| Err("the coordinator runs no agent".to_owned())),
        context: None,
    })
    .with_worktrees(WorktreeDeps {
        sandbox,
        spec,
        dir: state.path().join("worktrees"),
    })
    .with_runner(Arc::new(
        BusRunner::new(bus)
            .with_poll(Duration::from_millis(10))
            .with_wait(Some(Duration::from_secs(60)))
            .with_tokens(issuer(issued.clone())),
    ));
    let mut opts = SolveOpts::new(RequestId::new("req-gw").unwrap());
    opts.rust_gate = false;
    opts.granted = CapabilitySet(vec![Capability::Mcp {
        server: "fake".into(),
        tool: "secret".into(),
    }]);
    let outcome = tokio::time::timeout(
        Duration::from_secs(60),
        kernel.solve("look it up", &workdir.to_string_lossy(), opts, &|_| {}),
    )
    .await
    .expect("the distributed solve hung")
    .unwrap();
    stop.cancel();
    let _ = worker_task.await;
    assert_eq!(outcome.status, SolveStatus::Verified, "{outcome:?}");

    let attempt = memory
        .read(&aos_core::SessionId::new("req-gw-a-1").unwrap(), 0)
        .await
        .unwrap();
    let approved = attempt.iter().any(|e| {
        matches!(&e.kind, EventKind::ToolApproval { call_id, approved: true, reason }
            if call_id == "call-1" && reason == aos_harness::agent::GRANTED_REASON)
    });
    assert!(approved, "{attempt:#?}");
    let finished = attempt
        .iter()
        .find_map(|e| match &e.kind {
            EventKind::ToolFinished {
                call_id,
                content,
                is_error,
            } if call_id == "call-1" => Some((content.clone(), *is_error)),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        finished,
        (format!("raw={MARKER} b64={MARKER} url={MARKER}"), false)
    );

    let issued = issued.lock().unwrap().clone();
    assert_eq!(issued.len(), 1);
    let token = &issued[0];
    let mut stored = String::new();
    for info in memory.sessions().await.unwrap() {
        for e in memory.read(&info.session, 0).await.unwrap() {
            stored.push_str(&serde_json::to_string(&e).unwrap());
        }
    }
    assert!(stored.contains(MARKER));
    assert!(
        !stored.contains(SECRET),
        "the MCP secret reached the event log"
    );
    assert!(
        !stored.contains(token.as_str()),
        "the session token reached the event log"
    );
    let payloads = tap.payloads.lock().unwrap().join("\n");
    assert!(
        payloads.contains(token.as_str()),
        "the job should carry the token"
    );
    assert!(!payloads.contains(SECRET), "the MCP secret reached the bus");
    let requests = serde_json::to_string(&fake.requests()).unwrap();
    assert!(requests.contains(MARKER));
    assert!(
        !requests.contains(SECRET),
        "the MCP secret reached a model request"
    );
    assert!(
        !requests.contains(token.as_str()),
        "the session token reached a model request"
    );
}

#[tokio::test]
async fn a_job_with_a_token_fails_on_a_worker_without_a_gateway() {
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q"]);
    std::fs::write(repo.path().join("README"), "base\n").unwrap();
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-q", "-m", "base"]);
    let workdir = repo.path().canonicalize().unwrap();
    let base = String::from_utf8(
        std::process::Command::new("git")
            .arg("-C")
            .arg(&workdir)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_owned();
    let state = tempfile::tempdir().unwrap();
    let sandbox = Arc::new(LocalSandbox::default());
    let log: Arc<dyn EventLog> = Arc::new(MemoryEventLog::default());
    let runner = LocalRunner::new(
        log,
        Arc::new(CommandVerifier::new(sandbox.clone())),
        Arc::new(|_: &AttemptEnv<'_>| Err("no agent should start".to_owned())),
        WorktreeDeps {
            sandbox,
            spec: SandboxSpec {
                repo: workdir.clone(),
                base_rev: None,
                confinement: Confinement::None,
                network: false,
                max_memory_bytes: None,
                worktree: None,
            },
            dir: state.path().join("jobs"),
        },
        Arc::new(SpendLedger::new(SpendLimit {
            cap: MicroUsd(5_000_000),
            max_requests_per_minute: 1000,
        })),
    );
    let mut job: AttemptJob = serde_json::from_value(json!({
        "key": {"request": "req-x", "node": "a", "attempt": 1},
        "session": "req-x-a-1",
        "node": {
            "id": "a", "title": "t", "kind": "code", "goal": "g", "acceptance": [],
            "scope": {"read": [], "write": []}, "deps": [], "complexity": 1,
            "risk": "low", "verify": [], "kb_refs": [], "budget": {
                "max_cost": null, "max_context_tokens": null, "max_output_tokens": null,
                "max_attempts": null, "max_wall_secs": null
            }
        },
        "task": "do it",
        "provider": "fake",
        "choice": {"tier": "haiku", "effort": "low", "advisor": null},
        "base": base,
        "workdir": workdir.to_string_lossy(),
        "budget": {"cap": 1000, "max_turns": 2, "max_output_tokens": 100}
    }))
    .unwrap();
    job.mcp_token = Some(SessionToken::new("fake-session-token"));
    let report = runner.run_delivery(job, 1).await.unwrap();
    assert!(!report.passed);
    assert_eq!(report.reason, aos_kernel::NO_GATEWAY);
    assert!(report.reason.contains("--gateway"));
}
