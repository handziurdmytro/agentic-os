#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};

use aos_core::{
    BoxFuture, Capability, CapabilitySet, Effort, Event, EventKind, ModelRef, ProviderId, SessionId,
};
use aos_harness::agent::GRANTED_REASON;
use aos_harness::approval::{ApprovalRequest, Approver};
use aos_harness::{AgentLoop, RunSpec};
use aos_model::fake::FakeProvider;
use aos_model::{ChatResponse, Cost, ModelCapabilities, Part, StopReason, Usage};
use aos_store::{EventLog, MemoryEventLog};
use aos_tools::{Risk, Tool, ToolContext, ToolOutput, ToolSet, ToolSpec};
use serde_json::{Value, json};

struct Recorded(Mutex<usize>);

impl Approver for Recorded {
    fn approve<'a>(&'a self, _req: &'a ApprovalRequest) -> BoxFuture<'a, bool> {
        *self.0.lock().unwrap() += 1;
        Box::pin(async { false })
    }
}

struct FakeMcp {
    runs: Mutex<usize>,
    seen: Mutex<Vec<Option<CapabilitySet>>>,
}

impl Tool for FakeMcp {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "mcp__srv__act".into(),
            description: String::new(),
            input_schema: json!({"type": "object"}),
            risk: Risk::Irreversible,
            strict: false,
        }
    }

    fn capability(&self) -> Option<Capability> {
        Some(Capability::Mcp {
            server: "srv".into(),
            tool: "act".into(),
        })
    }

    fn execute<'a>(
        &'a self,
        ctx: &'a ToolContext,
        _input: Value,
    ) -> BoxFuture<'a, aos_tools::Result<ToolOutput>> {
        Box::pin(async move {
            *self.runs.lock().unwrap() += 1;
            self.seen.lock().unwrap().push(ctx.caps.clone());
            Ok(ToolOutput {
                content: "acted".into(),
                is_error: false,
                shell: None,
            })
        })
    }
}

fn model() -> ModelRef {
    ModelRef::new(ProviderId::new("test").unwrap(), "m").unwrap()
}

fn resp(parts: Vec<Part>, stop: StopReason) -> ChatResponse {
    ChatResponse {
        model: model(),
        parts,
        stop,
        usage: Usage::default(),
        cost: Cost::Priced(aos_core::MicroUsd(1)),
    }
}

async fn run(
    caps: Option<CapabilitySet>,
) -> (Vec<Event>, usize, usize, Vec<Option<CapabilitySet>>) {
    let fake = Arc::new(
        FakeProvider::new(ProviderId::new("test").unwrap(), 1).with_model(
            "m",
            ModelCapabilities {
                context_window: 100_000,
                max_output: 10_000,
                tool_use: true,
                effort: true,
                prompt_cache: true,
                advisor: false,
                structured_output: true,
                exact_token_count: true,
            },
        ),
    );
    fake.push(Ok(resp(
        vec![Part::ToolCall {
            id: "c0".into(),
            name: "mcp__srv__act".into(),
            input: json!({}),
        }],
        StopReason::ToolUse,
    )));
    fake.push(Ok(resp(
        vec![Part::Text {
            text: "done".into(),
        }],
        StopReason::EndTurn,
    )));
    let tool = Arc::new(FakeMcp {
        runs: Mutex::new(0),
        seen: Mutex::new(Vec::new()),
    });
    let approver = Arc::new(Recorded(Mutex::new(0)));
    let log = Arc::new(MemoryEventLog::default());
    let events: Arc<dyn EventLog> = log.clone();
    let approve: Arc<dyn Approver> = approver.clone();
    let ctx: ToolContext = serde_json::from_value(json!({"sandbox": "sb", "root": "/w"})).unwrap();
    let mut agent = AgentLoop::new(
        fake,
        events,
        ToolSet::new(vec![tool.clone() as Arc<dyn Tool>]).unwrap(),
        approve,
        ctx,
    );
    if let Some(c) = caps {
        agent = agent.with_capabilities(c);
    }
    let spec = RunSpec {
        session: SessionId::new("s").unwrap(),
        task: "t".into(),
        model: model(),
        effort: Some(Effort::Low),
        workdir: "/w".into(),
        max_turns: 5,
        max_output_tokens: 1000,
    };
    agent.start(spec, &|_| {}).await.unwrap();
    let evs = log.read(&SessionId::new("s").unwrap(), 0).await.unwrap();
    let runs = *tool.runs.lock().unwrap();
    let asked = *approver.0.lock().unwrap();
    let seen = tool.seen.lock().unwrap().clone();
    (evs, runs, asked, seen)
}

fn approvals(evs: &[Event]) -> Vec<(bool, String)> {
    evs.iter()
        .filter_map(|e| match &e.kind {
            EventKind::ToolApproval {
                approved, reason, ..
            } => Some((*approved, reason.clone())),
            _ => None,
        })
        .collect()
}

fn grant(tool: &str) -> Capability {
    Capability::Mcp {
        server: "srv".into(),
        tool: tool.into(),
    }
}

#[tokio::test]
async fn granted_mcp_tool_runs_without_the_approver() {
    for caps in [
        CapabilitySet(vec![grant("act")]),
        CapabilitySet(vec![grant("*")]),
        CapabilitySet(vec![
            grant("act"),
            Capability::Write {
                glob: "src/**".into(),
            },
        ]),
    ] {
        let (evs, runs, asked, seen) = run(Some(caps.clone())).await;
        assert_eq!((runs, asked), (1, 0), "{caps:?}");
        assert_eq!(seen, [Some(caps.clone())]);
        assert_eq!(approvals(&evs), [(true, GRANTED_REASON.to_owned())]);
        assert!(
            !evs.iter()
                .any(|e| matches!(e.kind, EventKind::CapabilityDenied { .. }))
        );
    }
}

#[tokio::test]
async fn ungranted_mcp_tool_still_needs_the_approver() {
    for caps in [
        None,
        Some(CapabilitySet(vec![grant("other")])),
        Some(CapabilitySet(vec![Capability::Mcp {
            server: "other".into(),
            tool: "*".into(),
        }])),
    ] {
        let (evs, runs, asked, _) = run(caps.clone()).await;
        assert_eq!((runs, asked), (0, 1), "{caps:?}");
        assert_eq!(approvals(&evs), [(false, String::new())]);
    }
}
