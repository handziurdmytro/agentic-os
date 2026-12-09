use std::sync::Arc;

use aos_core::{BoxFuture, MicroUsd, ModelRef, ProviderId};
use aos_model::{ChatRequest, ChatResponse, Cost, ModelCapabilities, ModelProvider, SpendLedger};

use crate::advisor::AdvisorTool;
use crate::convert::{ADVISOR_MAX_TOKENS, ADVISOR_MAX_USES};
use crate::convert::{from_wire, map_error, to_wire};
use crate::cost::{PricingMode, total_cost, worst_case};
use crate::messages::MessagesClient;
use crate::model::Model;
use crate::transport::{ApiKey, ClientConfig, HttpClient};
use crate::{ContentBlock, Error, Message, MessagesRequest, Result, Role};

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

#[derive(Debug)]
pub struct AnthropicProvider {
    messages: MessagesClient,
    pub streaming: bool,
    id: ProviderId,
}

impl AnthropicProvider {
    pub fn from_env(config: ClientConfig, ledger: Arc<SpendLedger>) -> Result<Self> {
        Self::new(config, ApiKey::from_env()?, ledger)
    }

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

    fn worst_case_cost(
        &self,
        model: &str,
        input_tokens: u64,
        max_output_tokens: u32,
        advisor: Option<&str>,
    ) -> Option<MicroUsd> {
        let executor = Model::from_id(model);
        let mut builder =
            MessagesRequest::builder(executor.clone(), max_output_tokens).message(Message {
                role: Role::User,
                content: vec![ContentBlock::text("-")],
            });
        if let Some(id) = advisor {
            let mut tool = AdvisorTool::new(&executor, Model::from_id(id)).ok()?;
            tool.max_uses = Some(ADVISOR_MAX_USES);
            tool.max_tokens = Some(ADVISOR_MAX_TOKENS);
            builder = builder.tool(tool);
        }
        let req = builder.build().ok()?;
        worst_case(&req, input_tokens, PricingMode::Standard).ok()
    }
}

fn price(model: &ModelRef, usage: &crate::types::response::Usage) -> Cost {
    match total_cost(&Model::from_id(&model.model), usage, PricingMode::Standard) {
        Ok(MicroUsd(n)) => Cost::Priced(MicroUsd(n)),
        Err(_) => Cost::Unknown,
    }
}
