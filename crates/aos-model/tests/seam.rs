#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll, Waker};

use aos_core::{BoxFuture, ModelRef, ProviderId};
use aos_model::*;
use serde_json::json;

fn block_on<F: Future>(fut: F) -> F::Output {
    let mut cx = Context::from_waker(Waker::noop());
    let mut fut = std::pin::pin!(fut);
    loop {
        if let Poll::Ready(v) = fut.as_mut().poll(&mut cx) {
            return v;
        }
    }
}

fn pid() -> ProviderId {
    ProviderId::new("test").unwrap()
}

fn mref(m: &str) -> ModelRef {
    ModelRef::new(pid(), m).unwrap()
}

fn caps(all: bool) -> ModelCapabilities {
    ModelCapabilities {
        context_window: 1000,
        max_output: 100,
        tool_use: all,
        effort: all,
        prompt_cache: all,
        advisor: all,
        structured_output: all,
        exact_token_count: all,
    }
}

fn request(model: &str) -> ChatRequest {
    ChatRequest {
        model: mref(model),
        system: vec![],
        messages: vec![ChatMessage {
            role: Role::User,
            parts: vec![Part::Text { text: "hi".into() }],
        }],
        tools: vec![],
        max_output_tokens: 16,
        effort: None,
        output_schema: None,
        cache: vec![],
        advisor: None,
    }
}

/// Counts how many times `send` reached "I/O" (past validation and capability checks).
struct Counting {
    id: ProviderId,
    io: AtomicUsize,
}

impl Counting {
    fn new() -> Self {
        Self {
            id: pid(),
            io: AtomicUsize::new(0),
        }
    }
}

impl ModelProvider for Counting {
    fn provider(&self) -> &ProviderId {
        &self.id
    }
    fn capabilities(&self, _model: &str) -> Option<ModelCapabilities> {
        Some(caps(false))
    }
    fn send(&self, request: ChatRequest) -> BoxFuture<'_, Result<ChatResponse>> {
        Box::pin(async move {
            request.validate()?;
            let c = self
                .capabilities(&request.model.model)
                .ok_or(Error::InvalidRequest("m".into()))?;
            c.check(&request)?;
            self.io.fetch_add(1, Ordering::SeqCst);
            Err(Error::Provider {
                retryable: false,
                message: "no io".into(),
            })
        })
    }
    fn count_tokens(&self, request: ChatRequest) -> BoxFuture<'_, Result<u64>> {
        Box::pin(async move {
            Err(Error::Unsupported {
                model: request.model,
                feature: "count_tokens",
            })
        })
    }
}

#[test]
fn provider_is_dyn_compatible() {
    let p: Arc<dyn ModelProvider> = Arc::new(Counting::new());
    assert_eq!(p.provider(), &pid());
    assert!(p.capabilities("x").is_some());
}

#[test]
fn unsupported_hint_rejected_before_send() {
    let p = Counting::new();
    let mut r = request("m");
    r.effort = Some(aos_core::Effort::High);
    let err = block_on(p.send(r)).unwrap_err();
    assert!(matches!(
        err,
        Error::Unsupported {
            feature: "effort",
            ..
        }
    ));
    assert_eq!(p.io.load(Ordering::SeqCst), 0);
}

#[test]
fn foreign_opaque_rejected() {
    let p = Counting::new();
    let mut r = request("m");
    r.messages[0].parts.push(Part::Opaque {
        model: mref("other"),
        raw: json!({"thinking": "x"}),
    });
    let err = block_on(p.send(r)).unwrap_err();
    assert!(matches!(err, Error::ForeignOpaque { .. }));
    assert_eq!(p.io.load(Ordering::SeqCst), 0);
}

#[test]
fn unknown_part_round_trips() {
    let part: Part = serde_json::from_value(json!({"type": "future_block", "a": 1})).unwrap();
    assert_eq!(part, Part::Unknown);
    let msg: ChatMessage = serde_json::from_value(json!({
        "role": "assistant",
        "parts": [{"type": "text", "text": "a"}, {"type": "future_block"}]
    }))
    .unwrap();
    assert_eq!(msg.parts.len(), 2);
    let back: ChatMessage = serde_json::from_str(&serde_json::to_string(&msg).unwrap()).unwrap();
    assert_eq!(back, msg);
}

#[cfg(feature = "fake")]
#[test]
fn fake_replays_and_records() {
    use aos_model::fake::FakeProvider;

    let fake = FakeProvider::new(pid(), 42)
        .with_model("full", caps(true))
        .with_model("bare", caps(false));
    let ok = ChatResponse {
        model: mref("full"),
        parts: vec![Part::Text { text: "yo".into() }],
        stop: StopReason::EndTurn,
        usage: Usage::default(),
        cost: Cost::Free,
    };
    fake.push(Ok(ok.clone()));

    let p: &dyn ModelProvider = &fake;
    assert_eq!(block_on(p.send(request("full"))).unwrap(), ok);
    assert!(matches!(
        block_on(p.send(request("full"))),
        Err(Error::Provider { .. })
    ));
    assert_eq!(block_on(p.count_tokens(request("full"))).unwrap(), 42);
    assert!(matches!(
        block_on(p.count_tokens(request("bare"))),
        Err(Error::Unsupported { .. })
    ));

    let mut hinted = request("bare");
    hinted.effort = Some(aos_core::Effort::Low);
    assert!(matches!(
        block_on(p.send(hinted)),
        Err(Error::Unsupported { .. })
    ));
    let other = ModelRef::new(ProviderId::new("elsewhere").unwrap(), "full").unwrap();
    let mut wrong = request("full");
    wrong.model = other;
    assert!(matches!(
        block_on(p.send(wrong)),
        Err(Error::WrongProvider { .. })
    ));
    assert!(matches!(
        block_on(p.send(request("nope"))),
        Err(Error::Unsupported { .. })
    ));

    assert_eq!(fake.requests().len(), 2);
}
