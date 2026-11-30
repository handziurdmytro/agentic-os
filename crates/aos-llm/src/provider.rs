//! `aos_model::ModelProvider` implementation backed by the Anthropic Messages API.

use std::sync::Arc;

use aos_core::{BoxFuture, MicroUsd, ModelRef, ProviderId};
use aos_model::{ChatRequest, ChatResponse, Cost, ModelCapabilities, ModelProvider, SpendLedger};

use crate::convert::{from_wire, map_error, to_wire};
use crate::cost::{PricingMode, cost};
use crate::messages::MessagesClient;
use crate::model::Model;
use crate::transport::{ApiKey, ClientConfig, HttpClient};
use crate::{Error, Result};

pub(crate) const PROVIDER_ID: &str = "anthropic";

const CAPABILITIES: ModelCapabilities = ModelCapabilities {
    context_window: 1_000_000,
    max_output: 128_000,
    tool_use: true,
    effort: true,
    prompt_cache: true,
    advisor: true,
    structured_output: true,
    exact_token_count: true,
};

const SERVED_MODELS: &[&str] = &[
    "claude-fable-5-2",
    "claude-mythos-5-2",
    "claude-opus-5-5",
    "claude-sonnet-5-5",
    "claude-haiku-5-5",
];

/// The Anthropic adapter of the model seam. Invariant: `provider()` is `anthropic`; it serves only
/// the models in the static capability table; `send` streams unless `streaming` is false, so long
/// outputs do not hit HTTP timeouts. The Messages client is private so every call goes through the
/// validating, capability-checked trait methods. There is no constructor without a spend ledger,
/// so every billed send is guarded by it (an over-cap send is `aos_model::Error::Spend`).
///
/// ```compile_fail,E0616
/// fn f(p: &aos_llm::AnthropicProvider) {
///     let _ = &p.messages;
/// }
/// ```
#[derive(Debug)]
pub struct AnthropicProvider {
    messages: MessagesClient,
    pub streaming: bool,
    id: ProviderId,
}

impl AnthropicProvider {
    /// Reads the key from `ANTHROPIC_API_KEY`; the only place the key is read. `ledger` is the
    /// run's shared spend ledger (one per run, the same `Arc` for every adapter).
    pub fn from_env(config: ClientConfig, ledger: Arc<SpendLedger>) -> Result<Self> {
        Self::new(config, ApiKey::from_env()?, ledger)
    }

    /// Every billed send reserves its worst-case cost on `ledger` before any billed I/O.
    pub fn new(config: ClientConfig, key: ApiKey, ledger: Arc<SpendLedger>) -> Result<Self> {
        let id = ProviderId::new(PROVIDER_ID).map_err(|e| Error::InvalidRequest(e.to_string()))?;
        Ok(Self {
            messages: MessagesClient::new(HttpClient::new(config, key)?, ledger),
            streaming: true,
            id,
        })
    }

    fn prepare(&self, request: &ChatRequest) -> aos_model::Result<crate::MessagesRequest> {
        request.validate()?;
        let wire = to_wire(request)?;
        Ok(wire)
    }
}

impl ModelProvider for AnthropicProvider {
    fn provider(&self) -> &ProviderId {
        &self.id
    }

    fn capabilities(&self, model: &str) -> Option<ModelCapabilities> {
        SERVED_MODELS.contains(&model).then_some(CAPABILITIES)
    }

    fn send(&self, request: ChatRequest) -> BoxFuture<'_, aos_model::Result<ChatResponse>> {
        Box::pin(async move {
            request.validate()?;
            let wire = to_wire(&request)?;
            let caps = self.capabilities(&request.model.model).ok_or_else(|| {
                aos_model::Error::Unsupported {
                    model: request.model.clone(),
                    feature: "model",
                }
            })?;
            caps.check(&request)?;
            let resp = if self.streaming {
                self.messages.stream_to_message(&wire).await
            } else {
                self.messages.create(&wire).await
            }
            .map_err(map_error)?;
            let priced = price(&request.model, &resp.usage);
            Ok(from_wire(&request.model, resp, priced))
        })
    }

    fn count_tokens(&self, request: ChatRequest) -> BoxFuture<'_, aos_model::Result<u64>> {
        Box::pin(async move {
            let wire = self.prepare(&request)?;
            self.messages.count_tokens(&wire).await.map_err(map_error)
        })
    }
}

fn price(model: &ModelRef, usage: &crate::types::response::Usage) -> Cost {
    match cost(&Model::from_id(&model.model), usage, PricingMode::Standard) {
        Ok(MicroUsd(n)) => Cost::Priced(MicroUsd(n)),
        Err(_) => Cost::Unknown,
    }
}
