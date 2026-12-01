use std::collections::HashSet;

use aos_core::{Effort, MicroUsd, ModelRef};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{Error, Result};

/// System text travels in `ChatRequest::system`, not as a role (unchecked).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    User,
    Assistant,
}

/// `Opaque` is valid only for the `ModelRef` that produced it
/// (test: tests/seam.rs::foreign_opaque_rejected) and is carried verbatim
/// (test: crates/aos-llm/tests/provider.rs::thinking_round_trips_as_opaque).
/// Unknown part types deserialize to `Unknown` (test: tests/seam.rs::unknown_part_round_trips).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Part {
    Text {
        text: String,
    },
    ToolCall {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        call_id: String,
        content: Vec<Part>,
        is_error: bool,
    },
    Opaque {
        model: ModelRef,
        raw: Value,
    },
    #[serde(other)]
    Unknown,
}

/// `parts` are in provider order (unchecked).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: Role,
    pub parts: Vec<Part>,
}

/// `input_schema` is a JSON Schema object (unchecked).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

/// `after_message` indexes into `ChatRequest::messages`
/// (test: src/chat.rs::tests::rejects_duplicate_tools_and_bad_cache_index).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheHint {
    pub after_message: usize,
}

/// `validate` requires messages non-empty, `max_output_tokens > 0`, unique tool names, opaque parts
/// of `model` and cache hints in range
/// (test: src/chat.rs::tests::rejects_empty_messages_and_zero_tokens, src/chat.rs::tests::rejects_duplicate_tools_and_bad_cache_index, src/chat.rs::tests::rejects_foreign_opaque_even_nested).
/// Optional fields are hints: a model
/// that lacks the feature rejects the request (test: tests/seam.rs::unsupported_hint_rejected_before_send, src/fake.rs::tests::rejected_request_not_recorded_and_script_kept).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatRequest {
    pub model: ModelRef,
    pub system: Vec<Part>,
    pub messages: Vec<ChatMessage>,
    pub tools: Vec<ToolSpec>,
    pub max_output_tokens: u32,
    pub effort: Option<Effort>,
    pub output_schema: Option<Value>,
    pub cache: Vec<CacheHint>,
    pub advisor: Option<ModelRef>,
}

fn check_opaque(parts: &[Part], request_model: &ModelRef) -> Result<()> {
    for part in parts {
        match part {
            Part::Opaque { model, .. } if model != request_model => {
                return Err(Error::ForeignOpaque {
                    part_model: model.clone(),
                    request_model: request_model.clone(),
                });
            }
            Part::ToolResult { content, .. } => check_opaque(content, request_model)?,
            _ => {}
        }
    }
    Ok(())
}

impl ChatRequest {
    /// Performs no I/O (unchecked).
    pub fn validate(&self) -> Result<()> {
        if self.messages.is_empty() {
            return Err(Error::InvalidRequest("messages must not be empty".into()));
        }
        if self.max_output_tokens == 0 {
            return Err(Error::InvalidRequest(
                "max_output_tokens must be > 0".into(),
            ));
        }
        let mut names = HashSet::new();
        for tool in &self.tools {
            if !names.insert(tool.name.as_str()) {
                return Err(Error::InvalidRequest(format!(
                    "duplicate tool name {:?}",
                    tool.name
                )));
            }
        }
        check_opaque(&self.system, &self.model)?;
        for message in &self.messages {
            check_opaque(&message.parts, &self.model)?;
        }
        for hint in &self.cache {
            if hint.after_message >= self.messages.len() {
                return Err(Error::InvalidRequest(format!(
                    "cache hint {} out of range for {} messages",
                    hint.after_message,
                    self.messages.len()
                )));
            }
        }
        Ok(())
    }
}

/// Unknown reasons deserialize to `Other` (test: src/chat.rs::tests::unknown_variants_deserialize).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum StopReason {
    EndTurn,
    ToolUse,
    MaxTokens,
    Refusal,
    #[serde(other)]
    Other,
}

/// Counts are as reported by the provider, never estimated (unchecked).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

/// `Unknown` means no price is available, which is not zero
/// (test: crates/aos-harness/tests/agent.rs::per_turn_spend_logged).
/// `Free` means a free tier; tokens are still recorded (unchecked).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum Cost {
    Priced(MicroUsd),
    Free,
    Unknown,
}

/// `model` produced `parts`; `Opaque` parts are verbatim and must be replayed only to that model
/// (test: crates/aos-llm/tests/provider.rs::thinking_round_trips_as_opaque, tests/seam.rs::foreign_opaque_rejected).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatResponse {
    pub model: ModelRef,
    pub parts: Vec<Part>,
    pub stop: StopReason,
    pub usage: Usage,
    pub cost: Cost,
}

#[cfg(test)]
mod tests {
    use super::*;
    use aos_core::ProviderId;

    fn mr(p: &str, m: &str) -> ModelRef {
        ModelRef::new(ProviderId::new(p).unwrap(), m).unwrap()
    }

    fn req() -> ChatRequest {
        ChatRequest {
            model: mr("fake", "m1"),
            system: vec![],
            messages: vec![ChatMessage {
                role: Role::User,
                parts: vec![Part::Text { text: "hi".into() }],
            }],
            tools: vec![],
            max_output_tokens: 10,
            effort: None,
            output_schema: None,
            cache: vec![],
            advisor: None,
        }
    }

    #[test]
    fn valid_request_passes() {
        assert!(req().validate().is_ok());
    }

    #[test]
    fn rejects_empty_messages_and_zero_tokens() {
        let mut r = req();
        r.messages.clear();
        assert!(matches!(r.validate(), Err(Error::InvalidRequest(_))));
        let mut r = req();
        r.max_output_tokens = 0;
        assert!(matches!(r.validate(), Err(Error::InvalidRequest(_))));
    }

    #[test]
    fn rejects_duplicate_tools_and_bad_cache_index() {
        let tool = ToolSpec {
            name: "t".into(),
            description: String::new(),
            input_schema: Value::Null,
        };
        let mut r = req();
        r.tools = vec![tool.clone(), tool];
        assert!(matches!(r.validate(), Err(Error::InvalidRequest(_))));
        let mut r = req();
        r.cache = vec![CacheHint { after_message: 1 }];
        assert!(matches!(r.validate(), Err(Error::InvalidRequest(_))));
        r.cache = vec![CacheHint { after_message: 0 }];
        assert!(r.validate().is_ok());
    }

    #[test]
    fn rejects_foreign_opaque_even_nested() {
        let mut r = req();
        r.messages[0].parts.push(Part::ToolResult {
            call_id: "c".into(),
            content: vec![Part::Opaque {
                model: mr("fake", "other"),
                raw: Value::Null,
            }],
            is_error: false,
        });
        assert!(matches!(r.validate(), Err(Error::ForeignOpaque { .. })));
        let mut r = req();
        r.system.push(Part::Opaque {
            model: mr("fake", "m1"),
            raw: Value::Null,
        });
        assert!(r.validate().is_ok());
    }

    #[test]
    fn unknown_variants_deserialize() {
        let p: Part = serde_json::from_str(r#"{"type":"hologram","x":1}"#).unwrap();
        assert_eq!(p, Part::Unknown);
        let s: StopReason = serde_json::from_str(r#""pause_turn""#).unwrap();
        assert_eq!(s, StopReason::Other);
    }
}
