//! Tool definitions and tool-use/tool-result blocks.

use crate::types::cache::CacheControl;
use crate::types::content::{ContentBlock, ToolResultBlock, ToolResultContent};
use crate::{Error, Result};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// A tool the model may call. Invariant: `input_schema` is a JSON Schema object; `None` optional
/// fields are omitted on the wire; fields this crate does not model are kept in `extra`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolDefinition {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub input_schema: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strict: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eager_input_streaming: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_control: Option<CacheControl>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl ToolDefinition {
    /// A tool with a hand-written JSON Schema. Invariant: `input_schema` is stored exactly as given
    /// (no `additionalProperties` closing, unlike [`Self::for_type`]), every optional field is
    /// `None` and `extra` is empty. Strict tool use additionally needs [`Self::strict`].
    pub fn new(name: impl Into<String>, input_schema: Value) -> Self {
        Self {
            name: name.into(),
            description: None,
            input_schema,
            strict: None,
            eager_input_streaming: None,
            cache_control: None,
            extra: Map::new(),
        }
    }

    /// A tool whose input schema is derived from `T`, so the schema and the parser of
    /// [`parse_tool_input`] cannot drift. The schema is closed (`additionalProperties: false`).
    /// The result is not strict until [`Self::strict`] is called.
    pub fn for_type<T: schemars::JsonSchema>(
        name: impl Into<String>,
        description: impl Into<String>,
    ) -> Self {
        Self::new(name, crate::schema::json_schema_for::<T>()).description(description)
    }

    /// Sets the tool description (`description` on the wire).
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Sets `strict: true`, which makes the model's tool input follow `input_schema` exactly.
    pub fn strict(mut self) -> Self {
        self.strict = Some(true);
        self
    }

    /// Sets `eager_input_streaming: true`, so tool input streams before it is complete.
    pub fn eager_input_streaming(mut self) -> Self {
        self.eager_input_streaming = Some(true);
        self
    }

    /// Sets a prompt-cache breakpoint on this tool definition.
    pub fn cache_control(mut self, cc: CacheControl) -> Self {
        self.cache_control = Some(cc);
        self
    }
}

/// How the model may use tools. Invariant: only `auto` and `none` exist; forced tool use
/// (`any`, `tool`) is deliberately unrepresentable because current models reject it (ADR-0006).
/// `Unknown` is only for deserializing a stored value from a newer AOS and is never sendable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[non_exhaustive]
pub enum ToolChoice {
    Auto {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        disable_parallel_tool_use: Option<bool>,
    },
    None,
    #[serde(other)]
    Unknown,
}

impl ToolChoice {
    /// `true` unless the value is `Unknown`; only sendable values may be placed in a request.
    pub fn is_sendable(&self) -> bool {
        !matches!(self, Self::Unknown)
    }
}

/// Deserializes the input of a `tool_use` block into `T`.
///
/// Errors: `Error::InvalidRequest` when `block` is not a `ToolUse` block; `Error::Decode` when its
/// input does not match `T`. The decode error holds only the category and position, never the
/// input value.
pub fn parse_tool_input<T: DeserializeOwned>(block: &ContentBlock) -> Result<T> {
    match block {
        ContentBlock::ToolUse(t) => {
            T::deserialize(&t.input).map_err(|e| Error::decode("tool input", &e))
        }
        _ => Err(Error::InvalidRequest(
            "parse_tool_input requires a tool_use block".into(),
        )),
    }
}

/// A successful (`is_error` false) or failed tool result with plain-text content. Invariant:
/// `is_error` is `Some(true)` only for failures and `None` otherwise, so the wire omits the
/// default.
pub fn tool_result(
    tool_use_id: impl Into<String>,
    content: impl Into<String>,
    is_error: bool,
) -> ContentBlock {
    ContentBlock::ToolResult(ToolResultBlock {
        tool_use_id: tool_use_id.into(),
        content: ToolResultContent::Text(content.into()),
        is_error: is_error.then_some(true),
        cache_control: None,
        extra: Map::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Error;
    use serde::Deserialize;
    use serde_json::json;

    #[derive(Debug, PartialEq, Deserialize, schemars::JsonSchema)]
    struct Args {
        city: String,
        days: u32,
    }

    fn weather() -> ToolDefinition {
        ToolDefinition::for_type::<Args>("weather", "Forecast for a city.")
    }

    #[test]
    fn schema_from_schemars_type() {
        let t = weather();
        assert_eq!(t.name, "weather");
        assert_eq!(t.description.as_deref(), Some("Forecast for a city."));
        assert_eq!(t.input_schema["additionalProperties"], false);
        assert!(t.input_schema["properties"]["city"].is_object());
        assert!(t.input_schema.get("$schema").is_none());
        assert_eq!(t.strict, None);
    }

    #[test]
    fn strict_tool_serializes_strict_true() {
        let v = serde_json::to_value(weather().strict()).unwrap();
        assert_eq!(v["strict"], json!(true));
        let v = serde_json::to_value(weather()).unwrap();
        assert!(v.get("strict").is_none());
    }

    #[test]
    fn eager_input_streaming_omitted_unless_set() {
        let v = serde_json::to_value(weather()).unwrap();
        assert!(v.get("eager_input_streaming").is_none());
        assert!(v.get("cache_control").is_none());
        let v = serde_json::to_value(weather().eager_input_streaming()).unwrap();
        assert_eq!(v["eager_input_streaming"], json!(true));
        let v = serde_json::to_value(weather().cache_control(CacheControl::ephemeral())).unwrap();
        assert_eq!(v["cache_control"], json!({"type": "ephemeral"}));
    }

    #[test]
    fn tool_definition_keeps_unknown_fields() {
        let v = json!({
            "name": "t",
            "input_schema": {"type": "object"},
            "defer_loading": true
        });
        let t: ToolDefinition = serde_json::from_value(v).unwrap();
        assert_eq!(t.extra["defer_loading"], json!(true));
        let back = serde_json::to_value(&t).unwrap();
        assert_eq!(back["defer_loading"], json!(true));
        assert!(back.get("description").is_none());
    }

    #[test]
    fn tool_choice_auto_and_none_serialize() {
        assert_eq!(
            serde_json::to_value(ToolChoice::Auto {
                disable_parallel_tool_use: None
            })
            .unwrap(),
            json!({"type": "auto"})
        );
        assert_eq!(
            serde_json::to_value(ToolChoice::Auto {
                disable_parallel_tool_use: Some(true)
            })
            .unwrap(),
            json!({"type": "auto", "disable_parallel_tool_use": true})
        );
        assert_eq!(
            serde_json::to_value(ToolChoice::None).unwrap(),
            json!({"type": "none"})
        );
        let parsed: ToolChoice = serde_json::from_value(json!({"type": "none"})).unwrap();
        assert_eq!(parsed, ToolChoice::None);
        assert!(parsed.is_sendable());
    }

    #[test]
    fn forced_tool_choice_unrepresentable() {
        // Exhaustive match: adding an `Any` or `Tool` variant breaks this test at compile time.
        fn name(c: ToolChoice) -> &'static str {
            match c {
                ToolChoice::Auto { .. } => "auto",
                ToolChoice::None => "none",
                ToolChoice::Unknown => "unknown",
            }
        }
        assert_eq!(name(ToolChoice::None), "none");
        for forced in [
            json!({"type": "any"}),
            json!({"type": "tool", "name": "weather"}),
        ] {
            let c: ToolChoice = serde_json::from_value(forced).unwrap();
            assert_eq!(c, ToolChoice::Unknown);
            assert!(!c.is_sendable());
        }
    }

    #[test]
    fn unknown_tool_choice_not_sendable() {
        let c: ToolChoice = serde_json::from_value(json!({"type": "future_mode"})).unwrap();
        assert_eq!(c, ToolChoice::Unknown);
        assert!(!c.is_sendable());
        assert!(
            ToolChoice::Auto {
                disable_parallel_tool_use: None
            }
            .is_sendable()
        );
    }

    fn tool_use(input: serde_json::Value) -> ContentBlock {
        serde_json::from_value(json!({
            "type": "tool_use", "id": "t1", "name": "weather", "input": input
        }))
        .unwrap()
    }

    #[test]
    fn parse_tool_input_typed() {
        let block = tool_use(json!({"city": "Kyiv", "days": 3}));
        let args: Args = parse_tool_input(&block).unwrap();
        assert_eq!(
            args,
            Args {
                city: "Kyiv".into(),
                days: 3
            }
        );
    }

    #[test]
    fn parse_tool_input_mismatch_is_decode_error() {
        let block = tool_use(json!({"city": 5}));
        let err = parse_tool_input::<Args>(&block).unwrap_err();
        assert!(matches!(err, Error::Decode { .. }), "got {err:?}");

        let text = ContentBlock::text("hello");
        let err = parse_tool_input::<Args>(&text).unwrap_err();
        assert!(matches!(err, Error::InvalidRequest(_)), "got {err:?}");
    }

    #[test]
    fn parse_tool_input_error_hides_input_value() {
        let block = tool_use(json!({"city": "Kyiv", "days": "SECRET"}));
        let err = parse_tool_input::<Args>(&block).unwrap_err();
        assert!(matches!(err, Error::Decode { .. }), "got {err:?}");
        assert!(!err.to_string().contains("SECRET"), "Display leaked: {err}");
        assert!(
            !format!("{err:?}").contains("SECRET"),
            "Debug leaked: {err:?}"
        );
    }

    #[test]
    fn tool_result_helper_sets_is_error() {
        let ok = tool_result("t1", "sunny", false);
        let ContentBlock::ToolResult(r) = &ok else {
            panic!("not a tool_result")
        };
        assert_eq!(r.tool_use_id, "t1");
        assert_eq!(r.is_error, None);
        assert_eq!(
            serde_json::to_value(&ok).unwrap(),
            json!({"type": "tool_result", "tool_use_id": "t1", "content": "sunny"})
        );

        let failed = tool_result("t1", "boom", true);
        let ContentBlock::ToolResult(r) = &failed else {
            panic!("not a tool_result")
        };
        assert_eq!(r.is_error, Some(true));
        assert_eq!(
            serde_json::to_value(&failed).unwrap()["is_error"],
            json!(true)
        );
    }

    #[test]
    fn new_keeps_schema_verbatim() {
        let schema = json!({
            "type": "object",
            "properties": {"q": {"type": "string"}}
        });
        let t = ToolDefinition::new("search", schema.clone());
        assert_eq!(t.input_schema, schema);
        assert_eq!(
            serde_json::to_value(&t).unwrap(),
            json!({"name": "search", "input_schema": schema})
        );
    }

    #[test]
    fn new_with_description_and_strict() {
        let t = ToolDefinition::new("search", json!({"type": "object"}))
            .description("Search the docs.")
            .strict();
        let v = serde_json::to_value(&t).unwrap();
        assert_eq!(v["description"], json!("Search the docs."));
        assert_eq!(v["strict"], json!(true));
        assert_eq!(v["input_schema"], json!({"type": "object"}));
    }
}
