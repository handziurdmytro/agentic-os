//! Mapping between the neutral `aos_model` chat types and the Anthropic wire types.

use aos_core::{ModelRef, ProviderId};
use aos_model::{CacheHint, ChatRequest, ChatResponse, Cost, Part};
use serde_json::Map;

use crate::Error;
use crate::advisor::AdvisorTool;
use crate::config::{GenerationConfig, OutputFormat, ThinkingMode};
use crate::model::Model;
use crate::provider::PROVIDER_ID;
use crate::tools::ToolDefinition;
use crate::types::cache::{CacheControl, CacheKind, CacheTtl};
use crate::types::content::{
    ContentBlock, Message, Role, ToolResultBlock, ToolResultContent, ToolUseBlock,
};
use crate::types::request::{MessagesRequest, SystemBlock};
use crate::types::response::{MessageResponse, StopReason};

type ModelResult<T> = aos_model::Result<T>;

/// Maps an aos-llm error into the seam's error. Invariant: the result never contains the API key
/// (aos-llm errors never carry it).
pub(crate) fn map_error(err: Error) -> aos_model::Error {
    match err {
        Error::InvalidRequest(m) => aos_model::Error::InvalidRequest(m),
        other => aos_model::Error::Provider {
            retryable: other.is_retryable(),
            message: other.to_string(),
        },
    }
}

fn provider_id() -> ModelResult<ProviderId> {
    ProviderId::new(PROVIDER_ID).map_err(|e| aos_model::Error::InvalidRequest(e.to_string()))
}

fn invalid(reason: impl Into<String>) -> aos_model::Error {
    aos_model::Error::InvalidRequest(reason.into())
}

fn parts_to_blocks(parts: &[Part]) -> ModelResult<Vec<ContentBlock>> {
    parts.iter().map(part_to_block).collect()
}

fn part_to_block(part: &Part) -> ModelResult<ContentBlock> {
    match part {
        Part::Text { text } => Ok(ContentBlock::text(text.clone())),
        Part::ToolCall { id, name, input } => Ok(ContentBlock::ToolUse(ToolUseBlock {
            id: id.clone(),
            name: name.clone(),
            input: input.clone(),
            cache_control: None,
            extra: Map::new(),
        })),
        Part::ToolResult {
            call_id,
            content,
            is_error,
        } => Ok(ContentBlock::ToolResult(ToolResultBlock {
            tool_use_id: call_id.clone(),
            content: ToolResultContent::Blocks(parts_to_blocks(content)?),
            is_error: is_error.then_some(true),
            cache_control: None,
            extra: Map::new(),
        })),
        Part::Opaque { raw, .. } => serde_json::from_value(raw.clone())
            .map_err(|e| map_error(Error::decode("opaque part", &e))),
        _ => Err(invalid("unsupported content part")),
    }
}

/// Builds the wire request for `req`. Invariant: the result passed `MessagesRequest::validate`;
/// opaque parts are sent as the raw block they carry.
pub(crate) fn to_wire(req: &ChatRequest) -> ModelResult<MessagesRequest> {
    if req.model.provider.as_str() != PROVIDER_ID {
        return Err(aos_model::Error::WrongProvider {
            expected: provider_id()?,
            got: req.model.clone(),
        });
    }
    let model = Model::from_id(&req.model.model);
    let mut builder = MessagesRequest::builder(model.clone(), req.max_output_tokens);

    for part in &req.system {
        match part {
            Part::Text { text } => builder = builder.system(SystemBlock::text(text.clone())),
            _ => return Err(invalid("system parts must be text")),
        }
    }

    let mut messages = Vec::with_capacity(req.messages.len());
    for m in &req.messages {
        messages.push(Message {
            role: match m.role {
                aos_model::Role::User => Role::User,
                aos_model::Role::Assistant => Role::Assistant,
            },
            content: parts_to_blocks(&m.parts)?,
        });
    }
    for CacheHint { after_message } in &req.cache {
        let slot = messages
            .get_mut(*after_message)
            .and_then(|m| m.content.last_mut())
            .and_then(ContentBlock::cache_control_mut)
            .ok_or_else(|| invalid("cache hint does not point at a cacheable block"))?;
        *slot = Some(CacheControl {
            kind: CacheKind::Ephemeral,
            ttl: Some(CacheTtl::FiveMinutes),
        });
    }
    for m in messages {
        builder = builder.message(m);
    }

    for t in &req.tools {
        builder = builder.tool(ToolDefinition {
            name: t.name.clone(),
            description: Some(t.description.clone()),
            input_schema: t.input_schema.clone(),
            strict: Some(true),
            eager_input_streaming: None,
            cache_control: None,
            extra: Map::new(),
        });
    }

    let effort = req
        .effort
        .or_else(|| model.default_effort())
        .ok_or_else(|| invalid(format!("no default effort for {}", req.model)))?;
    let generation =
        GenerationConfig::new(&model, effort, ThinkingMode::Default).map_err(map_error)?;
    builder = builder.generation(generation);

    if let Some(schema) = &req.output_schema {
        builder = builder.output_format(OutputFormat::JsonSchema {
            schema: schema.clone(),
        });
    }

    if let Some(advisor) = &req.advisor {
        if advisor.provider.as_str() != PROVIDER_ID {
            return Err(aos_model::Error::WrongProvider {
                expected: provider_id()?,
                got: advisor.clone(),
            });
        }
        let tool = AdvisorTool::new(&model, Model::from_id(&advisor.model)).map_err(map_error)?;
        builder = builder.tool(tool);
    }

    builder.build().map_err(map_error)
}

fn block_to_part(model: &ModelRef, block: ContentBlock) -> Part {
    match block {
        ContentBlock::Text(t) => Part::Text { text: t.text },
        ContentBlock::ToolUse(t) => Part::ToolCall {
            id: t.id,
            name: t.name,
            input: t.input,
        },
        ContentBlock::ToolResult(r) => Part::ToolResult {
            call_id: r.tool_use_id,
            content: match r.content {
                ToolResultContent::Text(text) => vec![Part::Text { text }],
                ToolResultContent::Blocks(blocks) => blocks
                    .into_iter()
                    .map(|b| block_to_part(model, b))
                    .collect(),
            },
            is_error: r.is_error.unwrap_or(false),
        },
        ContentBlock::Thinking(r)
        | ContentBlock::RedactedThinking(r)
        | ContentBlock::Unknown(r) => Part::Opaque {
            model: model.clone(),
            raw: r.0,
        },
        other => match serde_json::to_value(&other) {
            Ok(raw) => Part::Opaque {
                model: model.clone(),
                raw,
            },
            Err(_) => Part::Unknown,
        },
    }
}

fn stop_reason(r: Option<StopReason>) -> aos_model::StopReason {
    match r {
        Some(StopReason::EndTurn | StopReason::StopSequence) => aos_model::StopReason::EndTurn,
        Some(StopReason::ToolUse) => aos_model::StopReason::ToolUse,
        Some(StopReason::MaxTokens | StopReason::ModelContextWindowExceeded) => {
            aos_model::StopReason::MaxTokens
        }
        Some(StopReason::Refusal) => aos_model::StopReason::Refusal,
        _ => aos_model::StopReason::Other,
    }
}

/// Maps a wire response. Invariant: thinking, redacted thinking and unknown blocks become
/// `Part::Opaque` whose `raw` equals the received JSON.
pub(crate) fn from_wire(model: &ModelRef, resp: MessageResponse, cost: Cost) -> ChatResponse {
    ChatResponse {
        model: model.clone(),
        parts: resp
            .content
            .into_iter()
            .map(|b| block_to_part(model, b))
            .collect(),
        stop: stop_reason(resp.stop_reason),
        usage: aos_model::Usage {
            input: resp.usage.input_tokens,
            output: resp.usage.output_tokens,
            cache_read: resp.usage.cache_read_input_tokens,
            cache_write: resp.usage.cache_creation_input_tokens,
        },
        cost,
    }
}
