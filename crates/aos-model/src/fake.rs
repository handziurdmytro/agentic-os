//! Scripted provider for consumer tests (feature `fake`).

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use aos_core::{BoxFuture, ProviderId};

use crate::capabilities::ModelCapabilities;
use crate::chat::{ChatRequest, ChatResponse};
use crate::error::{Error, Result};
use crate::provider::ModelProvider;

/// Replays scripted results in order and records every request that passed validation.
/// Invariant: runs the same provider/validate/capability checks as a real adapter, so a request
/// that fails them is neither recorded nor consumes a scripted result.
pub struct FakeProvider {
    id: ProviderId,
    caps: HashMap<String, ModelCapabilities>,
    token_count: u64,
    script: Mutex<VecDeque<Result<ChatResponse>>>,
    seen: Mutex<Vec<ChatRequest>>,
}

impl FakeProvider {
    /// A provider with no models; `count_tokens` returns `token_count`.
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

    /// Queues the result of a future `send`.
    pub fn push(&self, result: Result<ChatResponse>) {
        if let Ok(mut q) = self.script.lock() {
            q.push_back(result);
        }
    }

    /// Requests accepted so far, in order.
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
