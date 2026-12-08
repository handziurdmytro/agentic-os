#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use aos_cli::app::{Deps, SandboxConfig};
use aos_cli::approve::TerminalApprover;
use aos_cli::args::SandboxChoice;
use aos_cli::solve::{JudgeChoice, SolveRunOpts, solve_with};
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

async fn solve(fake: Arc<FakeProvider>, judge: JudgeChoice) -> (i32, String) {
    let work = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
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
    };
    let mut out = Vec::new();
    let code = solve_with(
        opts,
        &SandboxConfig::new(SandboxChoice::None),
        deps,
        &state.path().join("events.db"),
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
    fake.push(reply("done", 10));
    fake.push(reply(r#"{"answer":true,"confidence":0.9}"#, 5));
    let (code, out) = solve(fake.clone(), JudgeChoice::Model).await;
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("node a [claude-haiku-5-5/low] PASS cost $0.000015"),
        "{out}"
    );
    let judged = &fake.requests()[2];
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
    for _ in 0..3 {
        fake.push(reply("done", 0));
        fake.push(reply(r#"{"answer":false,"confidence":0.95}"#, 0));
    }
    let (code, out) = solve(fake, JudgeChoice::Model).await;
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("the judge rejected"), "{out}");
}
