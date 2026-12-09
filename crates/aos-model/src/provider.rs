use aos_core::{BoxFuture, MicroUsd, ProviderId};

use crate::capabilities::ModelCapabilities;
use crate::chat::{ChatRequest, ChatResponse};
use crate::error::Result;

pub trait ModelProvider: Send + Sync {
    fn provider(&self) -> &ProviderId;

    fn capabilities(&self, model: &str) -> Option<ModelCapabilities>;

    fn send(&self, request: ChatRequest) -> BoxFuture<'_, Result<ChatResponse>>;

    fn count_tokens(&self, request: ChatRequest) -> BoxFuture<'_, Result<u64>>;

    fn worst_case_cost(
        &self,
        model: &str,
        input_tokens: u64,
        max_output_tokens: u32,
        advisor: Option<&str>,
    ) -> Option<MicroUsd> {
        let _ = (model, input_tokens, max_output_tokens, advisor);
        None
    }
}
