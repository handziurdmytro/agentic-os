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

/// `max_uses` set on every advisor tool `to_wire` builds. `cost::worst_case` refuses an advisor
/// without limits, so an unbounded advisor could never be sent under the spend ledger. Planner
/// default (T-0032), cheap to change.
pub(crate) const ADVISOR_MAX_USES: u32 = 3;

/// `max_tokens` (advisor output per call) set on every advisor tool `to_wire` builds; see
/// [`ADVISOR_MAX_USES`].
pub(crate) const ADVISOR_MAX_TOKENS: u32 = 2048;

/// Maps an aos-llm error into the seam's error. Invariant: the result never contains the API key
/// (aos-llm errors never carry it).
pub(crate) fn map_error(err: Error) -> aos_model::Error {
    match err {
        Error::InvalidRequest(m) => aos_model::Error::InvalidRequest(m),
        Error::Spend(e) => aos_model::Error::Spend(e),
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
        let mut tool =
            AdvisorTool::new(&model, Model::from_id(&advisor.model)).map_err(map_error)?;
        tool.max_uses = Some(ADVISOR_MAX_USES);
        tool.max_tokens = Some(ADVISOR_MAX_TOKENS);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advisor::ADVISOR_BETA;
    use aos_core::ProviderId;
    use aos_model::{ChatMessage, ToolSpec};
    use serde_json::{Value, json, to_value};

    fn model_ref(provider: &str, id: &str) -> ModelRef {
        ModelRef::new(ProviderId::new(provider).unwrap(), id).unwrap()
    }

    fn sonnet() -> ModelRef {
        model_ref(PROVIDER_ID, "claude-sonnet-5-5")
    }

    fn text_message(role: aos_model::Role, text: &str) -> ChatMessage {
        ChatMessage {
            role,
            parts: vec![Part::Text { text: text.into() }],
        }
    }

    fn request(messages: Vec<ChatMessage>) -> ChatRequest {
        ChatRequest {
            model: sonnet(),
            system: vec![],
            messages,
            tools: vec![],
            max_output_tokens: 256,
            effort: None,
            output_schema: None,
            cache: vec![],
            advisor: None,
        }
    }

    fn wire_json(req: &ChatRequest) -> Value {
        to_value(to_wire(req).unwrap()).unwrap()
    }

    #[test]
    fn cache_hint_marks_last_block_of_message() {
        let mut req = request(vec![
            text_message(aos_model::Role::User, "first"),
            text_message(aos_model::Role::Assistant, "reply"),
            text_message(aos_model::Role::User, "second"),
        ]);
        req.cache = vec![
            CacheHint { after_message: 0 },
            CacheHint { after_message: 2 },
        ];
        let v = wire_json(&req);
        let ephemeral = json!({"type": "ephemeral", "ttl": "5m"});
        assert_eq!(v["messages"][0]["content"][0]["cache_control"], ephemeral);
        assert_eq!(v["messages"][2]["content"][0]["cache_control"], ephemeral);
        assert!(
            v["messages"][1]["content"][0]
                .get("cache_control")
                .is_none()
        );

        req.cache = vec![CacheHint { after_message: 3 }];
        assert!(matches!(
            to_wire(&req),
            Err(aos_model::Error::InvalidRequest(_))
        ));

        let thinking = json!({"type": "thinking", "thinking": "t", "signature": "s"});
        let mut req = request(vec![
            ChatMessage {
                role: aos_model::Role::Assistant,
                parts: vec![Part::Opaque {
                    model: sonnet(),
                    raw: thinking,
                }],
            },
            text_message(aos_model::Role::User, "go"),
        ]);
        req.cache = vec![CacheHint { after_message: 0 }];
        assert!(matches!(
            to_wire(&req),
            Err(aos_model::Error::InvalidRequest(_))
        ));
    }

    #[test]
    fn tools_map_strict_with_description() {
        let schema = json!({
            "type": "object",
            "properties": {"query": {"type": "string"}},
            "required": ["query"]
        });
        let mut req = request(vec![text_message(aos_model::Role::User, "hi")]);
        req.tools = vec![ToolSpec {
            name: "search".into(),
            description: "Search the knowledge base".into(),
            input_schema: schema.clone(),
        }];
        let v = wire_json(&req);
        assert_eq!(
            v["tools"],
            json!([{
                "name": "search",
                "description": "Search the knowledge base",
                "input_schema": schema,
                "strict": true
            }])
        );
    }

    #[test]
    fn output_schema_maps_to_json_schema_format() {
        let schema = json!({
            "type": "object",
            "properties": {"verdict": {"type": "string"}}
        });
        let mut req = request(vec![text_message(aos_model::Role::User, "judge")]);
        req.output_schema = Some(schema.clone());
        let v = wire_json(&req);
        let expected = to_value(OutputFormat::JsonSchema { schema }).unwrap();
        assert_eq!(v["output_config"]["format"], expected);
    }

    #[test]
    fn advisor_maps_to_advisor_tool_and_beta() {
        let mut req = request(vec![text_message(aos_model::Role::User, "hi")]);
        req.advisor = Some(model_ref(PROVIDER_ID, "claude-opus-5-5"));
        let wire = to_wire(&req).unwrap();
        let v = to_value(&wire).unwrap();
        assert_eq!(v["tools"][0]["type"], "advisor_20260301");
        assert_eq!(v["tools"][0]["model"], "claude-opus-5-5");
        assert_eq!(v["tools"][0]["max_uses"], ADVISOR_MAX_USES);
        assert_eq!(v["tools"][0]["max_tokens"], ADVISOR_MAX_TOKENS);
        assert!(wire.required_betas().contains(&ADVISOR_BETA));
        assert!(crate::cost::worst_case(&wire, 1_000, crate::cost::PricingMode::Standard).is_ok());

        req.advisor = Some(model_ref("other", "claude-opus-5-5"));
        assert!(matches!(
            to_wire(&req),
            Err(aos_model::Error::WrongProvider { .. })
        ));

        req.advisor = Some(model_ref(PROVIDER_ID, "claude-haiku-5-5"));
        assert!(matches!(
            to_wire(&req),
            Err(aos_model::Error::InvalidRequest(_))
        ));
    }

    #[test]
    fn wrong_request_provider_rejected() {
        let mut req = request(vec![text_message(aos_model::Role::User, "hi")]);
        req.model = model_ref("other", "claude-sonnet-5-5");
        assert!(matches!(
            to_wire(&req),
            Err(aos_model::Error::WrongProvider { .. })
        ));
    }
}
