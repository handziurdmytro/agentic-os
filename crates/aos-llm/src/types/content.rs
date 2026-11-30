//! Content blocks.

use super::cache::CacheControl;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

/// Conversation role. Invariant: unknown roles deserialize to `Unknown`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Role {
    User,
    Assistant,
    /// Mid-conversation system message.
    System,
    #[serde(other)]
    Unknown,
}

/// One conversation turn. Invariant: always serializes `content` as an array; a plain-string
/// `content` on input becomes one Text block.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Message {
    pub role: Role,
    pub content: Vec<ContentBlock>,
}

impl<'de> Deserialize<'de> for Message {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Content {
            Text(String),
            Blocks(Vec<ContentBlock>),
        }
        #[derive(Deserialize)]
        struct Wire {
            role: Role,
            content: Content,
        }
        let w = Wire::deserialize(d)?;
        let content = match w.content {
            Content::Text(s) => vec![ContentBlock::text(s)],
            Content::Blocks(b) => b,
        };
        Ok(Self {
            role: w.role,
            content,
        })
    }
}

/// A block exactly as the API sent it. Invariant: serialized byte-for-byte as the stored `Value`
/// (thinking and unmodelled blocks must go back to the API unchanged).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RawBlock(pub Value);

impl RawBlock {
    /// The block's `type` field, if present.
    pub fn block_type(&self) -> Option<&str> {
        self.0.get("type").and_then(Value::as_str)
    }

    /// The `thinking` text of a thinking block.
    pub fn thinking_text(&self) -> Option<&str> {
        self.0.get("thinking").and_then(Value::as_str)
    }
}

/// Text block. Invariant: unknown fields are kept in `extra` and re-serialized.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextBlock {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citations: Option<Vec<Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_control: Option<CacheControl>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Image block; `source` is not modelled. Invariant: unknown fields kept in `extra`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImageBlock {
    pub source: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_control: Option<CacheControl>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Tool call by the model. Invariant: unknown fields kept in `extra`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolUseBlock {
    pub id: String,
    pub name: String,
    pub input: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_control: Option<CacheControl>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Tool result sent back. Invariant: unknown fields kept in `extra`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolResultBlock {
    pub tool_use_id: String,
    #[serde(default = "empty_result", skip_serializing_if = "is_empty_blocks")]
    pub content: ToolResultContent,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_error: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_control: Option<CacheControl>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

fn empty_result() -> ToolResultContent {
    ToolResultContent::Blocks(Vec::new())
}

fn is_empty_blocks(c: &ToolResultContent) -> bool {
    matches!(c, ToolResultContent::Blocks(b) if b.is_empty())
}

/// Tool result payload. Invariant: a string stays a string, an array stays an array.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ToolResultContent {
    Text(String),
    Blocks(Vec<ContentBlock>),
}

/// A content block. Invariant: `Thinking`, `RedactedThinking` and `Unknown` hold the raw JSON and
/// round-trip unchanged; typed blocks keep unknown fields.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum ContentBlock {
    Text(TextBlock),
    Image(ImageBlock),
    ToolUse(ToolUseBlock),
    ToolResult(ToolResultBlock),
    Thinking(RawBlock),
    RedactedThinking(RawBlock),
    Unknown(RawBlock),
}

impl ContentBlock {
    /// A plain text block without cache control.
    pub fn text(s: impl Into<String>) -> Self {
        Self::Text(TextBlock {
            text: s.into(),
            citations: None,
            cache_control: None,
            extra: Map::new(),
        })
    }

    /// The `cache_control` slot of a typed block; `None` for raw blocks.
    pub fn cache_control_mut(&mut self) -> Option<&mut Option<CacheControl>> {
        match self {
            Self::Text(b) => Some(&mut b.cache_control),
            Self::Image(b) => Some(&mut b.cache_control),
            Self::ToolUse(b) => Some(&mut b.cache_control),
            Self::ToolResult(b) => Some(&mut b.cache_control),
            Self::Thinking(_) | Self::RedactedThinking(_) | Self::Unknown(_) => None,
        }
    }
}

fn tagged<T: Serialize, E: serde::ser::Error>(ty: &str, b: &T) -> Result<Value, E> {
    let mut v = serde_json::to_value(b).map_err(E::custom)?;
    if let Value::Object(m) = &mut v {
        m.insert("type".into(), Value::String(ty.into()));
    }
    Ok(v)
}

impl Serialize for ContentBlock {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Text(b) => tagged("text", b)?.serialize(s),
            Self::Image(b) => tagged("image", b)?.serialize(s),
            Self::ToolUse(b) => tagged("tool_use", b)?.serialize(s),
            Self::ToolResult(b) => tagged("tool_result", b)?.serialize(s),
            Self::Thinking(r) | Self::RedactedThinking(r) | Self::Unknown(r) => r.serialize(s),
        }
    }
}

/// Deserializes a block into its typed struct with the `type` key removed.
fn parse_typed<T: DeserializeOwned>(v: &Value) -> Result<T, serde_json::Error> {
    let mut v = v.clone();
    if let Value::Object(m) = &mut v {
        m.remove("type");
    }
    serde_json::from_value(v)
}

/// Value-free description of a serde error for logging. serde_json messages for invalid types
/// quote the offending value, so only `missing field` names (taken from the struct definition) are
/// kept; everything else is reduced to the error category.
fn safe_reason(err: &serde_json::Error) -> String {
    let msg = err.to_string();
    if let Some(rest) = msg.strip_prefix("missing field `")
        && let Some((name, _)) = rest.split_once('`')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return format!("missing field `{name}`");
    }
    format!("{:?}", err.classify())
}

/// Invariant: a block never fails the enclosing message. A known type whose fields do not match
/// its typed struct becomes `Unknown(RawBlock)` with the original JSON, and a `warn` is logged with
/// the block type and a value-free reason only.
impl<'de> Deserialize<'de> for ContentBlock {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        let ty = v.get("type").and_then(Value::as_str).map(str::to_owned);
        let typed = match ty.as_deref() {
            Some("text") => Some(parse_typed(&v).map(Self::Text)),
            Some("image") => Some(parse_typed(&v).map(Self::Image)),
            Some("tool_use") => Some(parse_typed(&v).map(Self::ToolUse)),
            Some("tool_result") => Some(parse_typed(&v).map(Self::ToolResult)),
            _ => None,
        };
        Ok(match (typed, ty.as_deref()) {
            (Some(Ok(block)), _) => block,
            (Some(Err(err)), block_type) => {
                let block_type = block_type.unwrap_or_default();
                tracing::warn!(block_type, reason = %safe_reason(&err), "malformed known content block kept raw");
                Self::Unknown(RawBlock(v))
            }
            (None, Some("thinking")) => Self::Thinking(RawBlock(v)),
            (None, Some("redacted_thinking")) => Self::RedactedThinking(RawBlock(v)),
            (None, _) => Self::Unknown(RawBlock(v)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::cache::CacheTtl;
    use serde_json::json;

    fn round_trip(v: Value) -> ContentBlock {
        let b: ContentBlock = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(serde_json::to_value(&b).unwrap(), v);
        b
    }

    #[test]
    fn text_block_unknown_ttl_round_trips() {
        round_trip(json!({
            "type":"text","text":"hi",
            "cache_control":{"type":"ephemeral","ttl":"24h"}
        }));
    }

    #[test]
    fn text_block_round_trips() {
        let b = round_trip(json!({"type":"text","text":"hi"}));
        assert_eq!(b, ContentBlock::text("hi"));
        let mut b = round_trip(json!({
            "type":"text","text":"hi","citations":[{"k":1}],
            "cache_control":{"type":"ephemeral","ttl":"1h"}
        }));
        let slot = b.cache_control_mut().unwrap();
        assert_eq!(slot.as_ref().unwrap().ttl, Some(CacheTtl::OneHour));
    }

    #[test]
    fn tool_use_and_tool_result_round_trip() {
        round_trip(json!({"type":"tool_use","id":"t1","name":"f","input":{"a":[1,2]}}));
        round_trip(json!({"type":"tool_result","tool_use_id":"t1","content":"ok"}));
        let b = round_trip(json!({
            "type":"tool_result","tool_use_id":"t1","is_error":true,
            "content":[{"type":"text","text":"boom"}],
            "cache_control":{"type":"ephemeral"}
        }));
        let ContentBlock::ToolResult(r) = b else {
            panic!("not a tool_result")
        };
        assert!(matches!(r.content, ToolResultContent::Blocks(_)));
        assert_eq!(r.is_error, Some(true));
    }

    #[test]
    fn thinking_blocks_round_trip_unchanged() {
        let t = json!({"type":"thinking","thinking":"hmm","signature":"sig=="});
        let ContentBlock::Thinking(r) = round_trip(t) else {
            panic!("not thinking")
        };
        assert_eq!(r.thinking_text(), Some("hmm"));
        assert_eq!(r.block_type(), Some("thinking"));
        let b = round_trip(json!({"type":"redacted_thinking","data":"abc"}));
        assert!(matches!(b, ContentBlock::RedactedThinking(_)));
    }

    #[test]
    fn unknown_block_kept_as_raw_value() {
        let v = json!({"type":"advisor_tool_result","content":{"x":[1]},"n":null});
        let mut b = round_trip(v.clone());
        assert_eq!(b, ContentBlock::Unknown(RawBlock(v)));
        assert!(b.cache_control_mut().is_none());
        round_trip(json!({"no_type":true}));
    }

    #[test]
    fn unknown_fields_on_typed_block_preserved() {
        let b = round_trip(json!({"type":"text","text":"x","future":{"a":1}}));
        let ContentBlock::Text(t) = b else {
            panic!("not text")
        };
        assert_eq!(t.extra["future"], json!({"a":1}));
        round_trip(json!({"type":"tool_use","id":"i","name":"n","input":{},"caller":"z"}));
        round_trip(json!({"type":"image","source":{"type":"base64"},"extra_f":1}));
    }

    #[test]
    fn string_content_becomes_text_block() {
        let m: Message = serde_json::from_value(json!({"role":"user","content":"hello"})).unwrap();
        assert_eq!(m.content, vec![ContentBlock::text("hello")]);
        assert_eq!(
            serde_json::to_value(&m).unwrap(),
            json!({"role":"user","content":[{"type":"text","text":"hello"}]})
        );
        let m: Message = serde_json::from_value(json!({"role":"weird","content":[]})).unwrap();
        assert_eq!(m.role, Role::Unknown);
    }

    #[test]
    fn malformed_text_block_falls_back_to_raw() {
        let v = json!({"type":"text"});
        let b: ContentBlock = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(b, ContentBlock::Unknown(RawBlock(v.clone())));
        assert_eq!(serde_json::to_value(&b).unwrap(), v);
    }

    #[test]
    fn safe_reason_never_contains_block_content() {
        let bad = json!({"type":"text","text":"x","cache_control":"SECRET"});
        let err = parse_typed::<TextBlock>(&bad).unwrap_err();
        assert!(
            err.to_string().contains("SECRET"),
            "premise: serde quotes the value"
        );
        assert!(!safe_reason(&err).contains("SECRET"));
        let err = parse_typed::<TextBlock>(&json!({"type":"text"})).unwrap_err();
        assert_eq!(safe_reason(&err), "missing field `text`");
    }

    #[test]
    fn malformed_tool_use_falls_back_to_raw() {
        let v = json!({"type":"tool_use","id":"t1","name":"f"});
        let b: ContentBlock = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(b, ContentBlock::Unknown(RawBlock(v.clone())));
        assert_eq!(serde_json::to_value(&b).unwrap(), v);
    }
}
