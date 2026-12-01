use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use aos_core::{BoxFuture, ProviderId};

use crate::capabilities::ModelCapabilities;
use crate::chat::{ChatRequest, ChatResponse};
use crate::error::{Error, Result};
use crate::provider::ModelProvider;

/// Runs the same provider/validate/capability checks as a real adapter: a request that fails them
/// is neither recorded nor consumes a scripted result
/// (test: src/fake.rs::tests::rejected_request_not_recorded_and_script_kept).
/// An exhausted script returns a non-retryable `Provider` error
/// (test: src/fake.rs::tests::script_replays_in_order_then_exhausted).
pub struct FakeProvider {
    id: ProviderId,
    caps: HashMap<String, ModelCapabilities>,
    token_count: u64,
    script: Mutex<VecDeque<Result<ChatResponse>>>,
    seen: Mutex<Vec<ChatRequest>>,
}

impl FakeProvider {
    /// A provider with no models; `count_tokens` returns `token_count`
    /// (test: tests/seam.rs::fake_replays_and_records).
    pub fn new(id: ProviderId, token_count: u64) -> Self {
        Self {
            id,
            caps: HashMap::new(),
            token_count,
            script: Mutex::new(VecDeque::new()),
            seen: Mutex::new(Vec::new()),
        }
    }

    pub fn with_model(mut self, model: impl Into<String>, caps: ModelCapabilities) -> Self {
        self.caps.insert(model.into(), caps);
        self
    }

    pub fn push(&self, result: Result<ChatResponse>) {
        if let Ok(mut q) = self.script.lock() {
            q.push_back(result);
        }
    }

    /// Accepted requests in send order (test: crates/aos-harness/tests/agent.rs::runs_tool_then_completes).
    pub fn requests(&self) -> Vec<ChatRequest> {
        self.seen.lock().map(|s| s.clone()).unwrap_or_default()
    }

    fn admit(&self, request: &ChatRequest) -> Result<ModelCapabilities> {
        if request.model.provider != self.id {
            return Err(Error::WrongProvider {
                expected: self.id.clone(),
                got: request.model.clone(),
            });
        }
        request.validate()?;
        let caps = self
            .capabilities(&request.model.model)
            .ok_or_else(|| Error::Unsupported {
                model: request.model.clone(),
                feature: "model",
            })?;
        caps.check(request)?;
        Ok(caps)
    }
}

impl ModelProvider for FakeProvider {
    fn provider(&self) -> &ProviderId {
        &self.id
    }

    fn capabilities(&self, model: &str) -> Option<ModelCapabilities> {
        self.caps.get(model).copied()
    }

    fn send(&self, request: ChatRequest) -> BoxFuture<'_, Result<ChatResponse>> {
        Box::pin(async move {
            self.admit(&request)?;
            if let Ok(mut s) = self.seen.lock() {
                s.push(request);
            }
            let next = self.script.lock().ok().and_then(|mut q| q.pop_front());
            next.unwrap_or_else(|| {
                Err(Error::Provider {
                    retryable: false,
                    message: "fake script exhausted".into(),
                })
            })
        })
    }

    fn count_tokens(&self, request: ChatRequest) -> BoxFuture<'_, Result<u64>> {
        Box::pin(async move {
            let caps = self.admit(&request)?;
            if !caps.exact_token_count {
                return Err(Error::Unsupported {
                    model: request.model,
                    feature: "count_tokens",
                });
            }
            Ok(self.token_count)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::{ChatMessage, Cost, Part, Role, StopReason, Usage};
    use aos_core::{Effort, ModelRef};
    use std::future::Future;
    use std::task::{Context, Poll, Waker};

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

    fn scripted_fake() -> FakeProvider {
        FakeProvider::new(pid(), 42)
            .with_model("full", caps(true))
            .with_model("bare", caps(false))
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

    fn response(model: &str, text: &str) -> ChatResponse {
        ChatResponse {
            model: mref(model),
            parts: vec![Part::Text { text: text.into() }],
            stop: StopReason::EndTurn,
            usage: Usage::default(),
            cost: Cost::Free,
        }
    }

    #[test]
    fn rejected_request_not_recorded_and_script_kept() {
        let fake = scripted_fake();
        let ok = response("full", "kept");
        fake.push(Ok(ok.clone()));
        let p: &dyn ModelProvider = &fake;

        let mut wrong = request("full");
        wrong.model = ModelRef::new(ProviderId::new("elsewhere").unwrap(), "full").unwrap();
        assert!(matches!(
            block_on(p.send(wrong)),
            Err(Error::WrongProvider { .. })
        ));

        let mut empty = request("full");
        empty.messages.clear();
        assert!(matches!(
            block_on(p.send(empty)),
            Err(Error::InvalidRequest(_))
        ));

        assert!(matches!(
            block_on(p.send(request("nope"))),
            Err(Error::Unsupported {
                feature: "model",
                ..
            })
        ));

        let mut hinted = request("bare");
        hinted.effort = Some(Effort::Low);
        assert!(matches!(
            block_on(p.send(hinted)),
            Err(Error::Unsupported {
                feature: "effort",
                ..
            })
        ));

        assert!(fake.requests().is_empty());
        assert_eq!(block_on(p.send(request("full"))).unwrap(), ok);
        assert_eq!(fake.requests().len(), 1);
    }

    #[test]
    fn count_tokens_neither_records_nor_consumes() {
        let fake = scripted_fake();
        let scripted = response("full", "after count");
        fake.push(Ok(scripted.clone()));
        let p: &dyn ModelProvider = &fake;

        assert_eq!(block_on(p.count_tokens(request("full"))).unwrap(), 42);
        assert!(matches!(
            block_on(p.count_tokens(request("bare"))),
            Err(Error::Unsupported {
                feature: "count_tokens",
                ..
            })
        ));
        assert!(fake.requests().is_empty());
        assert_eq!(block_on(p.send(request("full"))).unwrap(), scripted);
    }

    #[test]
    fn script_replays_in_order_then_exhausted() {
        let fake = scripted_fake();
        let a = response("full", "a");
        let b = response("full", "b");
        fake.push(Ok(a.clone()));
        fake.push(Err(Error::Provider {
            retryable: true,
            message: "transient".into(),
        }));
        fake.push(Ok(b.clone()));
        let p: &dyn ModelProvider = &fake;

        assert_eq!(block_on(p.send(request("full"))).unwrap(), a);
        assert!(matches!(
            block_on(p.send(request("full"))),
            Err(Error::Provider {
                retryable: true,
                ..
            })
        ));
        assert_eq!(block_on(p.send(request("full"))).unwrap(), b);
        assert_eq!(fake.requests().len(), 3);
        assert!(matches!(
            block_on(p.send(request("full"))),
            Err(Error::Provider {
                retryable: false,
                ..
            })
        ));
    }
}
