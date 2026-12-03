use super::content::ContentBlock;
use super::content::Role;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

/// Unknown top-level fields are ignored (unchecked).
/// A malformed content block does not fail the response (test: src/types/response.rs::tests::malformed_block_does_not_fail_response).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MessageResponse {
    pub id: String,
    pub role: Role,
    pub model: String,
    pub content: Vec<ContentBlock>,
    #[serde(default)]
    pub stop_reason: Option<StopReason>,
    #[serde(default)]
    pub stop_sequence: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_details: Option<Value>,
    pub usage: Usage,
}

/// Unknown reasons deserialize to `Unknown` (test: src/types/response.rs::tests::stop_reason_refusal_and_unknown).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum StopReason {
    EndTurn,
    MaxTokens,
    StopSequence,
    ToolUse,
    PauseTurn,
    Refusal,
    ModelContextWindowExceeded,
    #[serde(other)]
    Unknown,
}

fn null_as_zero<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    Ok(Option::<u64>::deserialize(d)?.unwrap_or(0))
}

/// Counts are tokens. Missing counts read as 0 (test: src/types/response.rs::tests::usage_cache_creation_breakdown); null reads as 0 (unchecked).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    #[serde(default, deserialize_with = "null_as_zero")]
    pub input_tokens: u64,
    #[serde(default, deserialize_with = "null_as_zero")]
    pub output_tokens: u64,
    #[serde(default, deserialize_with = "null_as_zero")]
    pub cache_creation_input_tokens: u64,
    #[serde(default, deserialize_with = "null_as_zero")]
    pub cache_read_input_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_creation: Option<CacheCreation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_tier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_tool_use: Option<Value>,
}

impl Usage {
    /// Fresh input + cache writes + cache reads (test: src/types/response.rs::tests::usage_cache_creation_breakdown).
    pub fn prompt_tokens(&self) -> u64 {
        self.input_tokens + self.cache_creation_input_tokens + self.cache_read_input_tokens
    }
}

/// Counts are tokens (unchecked).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CacheCreation {
    #[serde(default, deserialize_with = "null_as_zero")]
    pub ephemeral_5m_input_tokens: u64,
    #[serde(default, deserialize_with = "null_as_zero")]
    pub ephemeral_1h_input_tokens: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn load(s: &str) -> MessageResponse {
        serde_json::from_str(s).unwrap()
    }

    #[test]
    fn response_fixtures_deserialize() {
        let text = load(include_str!(
            "../../tests/fixtures/messages/response_text.json"
        ));
        assert_eq!(text.stop_reason, Some(StopReason::EndTurn));
        assert_eq!(
            text.content,
            vec![ContentBlock::text("Hello! How can I help?")]
        );

        let tool = load(include_str!(
            "../../tests/fixtures/messages/response_tool_use.json"
        ));
        assert_eq!(tool.stop_reason, Some(StopReason::ToolUse));
        assert!(matches!(tool.content[1], ContentBlock::ToolUse(_)));

        let think = load(include_str!(
            "../../tests/fixtures/messages/response_thinking.json"
        ));
        assert!(matches!(think.content[0], ContentBlock::Thinking(_)));
        assert!(matches!(
            think.content[1],
            ContentBlock::RedactedThinking(_)
        ));
        let raw: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/messages/response_thinking.json"
        ))
        .unwrap();
        assert_eq!(
            serde_json::to_value(&think.content).unwrap(),
            raw["content"]
        );

        let unk = load(include_str!(
            "../../tests/fixtures/messages/response_unknown.json"
        ));
        assert!(matches!(unk.content[0], ContentBlock::Unknown(_)));
        let raw: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/messages/response_unknown.json"
        ))
        .unwrap();
        assert_eq!(serde_json::to_value(&unk.content).unwrap(), raw["content"]);
        assert_eq!(unk.usage.cache_creation_input_tokens, 0);
    }

    #[test]
    fn stop_reason_refusal_and_unknown() {
        let r = load(include_str!(
            "../../tests/fixtures/messages/response_refusal.json"
        ));
        assert_eq!(r.stop_reason, Some(StopReason::Refusal));
        assert_eq!(r.stop_details.unwrap()["category"], json!("policy"));
        let u = load(include_str!(
            "../../tests/fixtures/messages/response_unknown.json"
        ));
        assert_eq!(u.stop_reason, Some(StopReason::Unknown));
        let s: StopReason = serde_json::from_value(json!("model_context_window_exceeded")).unwrap();
        assert_eq!(s, StopReason::ModelContextWindowExceeded);
    }

    #[test]
    fn usage_cache_creation_breakdown() {
        let r = load(include_str!(
            "../../tests/fixtures/messages/response_tool_use.json"
        ));
        let cc = r.usage.cache_creation.clone().unwrap();
        assert_eq!(
            (cc.ephemeral_5m_input_tokens, cc.ephemeral_1h_input_tokens),
            (60, 40)
        );
        assert_eq!(r.usage.prompt_tokens(), 300 + 100 + 200);
        let u: Usage = serde_json::from_value(json!({"input_tokens":1,"output_tokens":2})).unwrap();
        assert_eq!(u.prompt_tokens(), 1);
        assert!(u.cache_creation.is_none());
    }

    #[test]
    fn malformed_block_does_not_fail_response() {
        let r: MessageResponse = serde_json::from_value(json!({
            "id": "msg_1",
            "role": "assistant",
            "model": "claude-test",
            "content": [
                {"type": "text"},
                {"type": "text", "text": "ok"}
            ],
            "usage": {"input_tokens": 1, "output_tokens": 1}
        }))
        .unwrap();
        assert_eq!(r.content.len(), 2);
        assert!(matches!(r.content[0], ContentBlock::Unknown(_)));
        assert_eq!(r.content[1], ContentBlock::text("ok"));
    }
}
