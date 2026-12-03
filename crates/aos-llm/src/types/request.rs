use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::cache::{CacheControl, CacheTtl};
use super::content::{ContentBlock, Message, Role, ToolResultContent};
use crate::advisor::{ADVISOR_BETA, AdvisorTool, validate_pair};
use crate::config::{GenerationConfig, OutputConfig, OutputFormat, ThinkingParam};
use crate::model::Model;
use crate::tools::{ToolChoice, ToolDefinition};
use crate::{Error, Result};

/// Most cache breakpoints the API accepts in one request (test: src/types/request.rs::tests::four_breakpoints_accepted, src/types/request.rs::tests::five_breakpoints_rejected).
const MAX_BREAKPOINTS: usize = 4;

/// Serialized untagged, exactly as the inner value. On deserialize a value with `input_schema` is
/// `Custom`, one of type `advisor_20260301` is `Advisor`, anything else is kept verbatim in `Raw`
/// (test: src/types/request.rs::tests::request_round_trips_serde).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
#[non_exhaustive]
pub enum Tool {
    Custom(ToolDefinition),
    Advisor(AdvisorTool),
    Raw(Value),
}

impl From<ToolDefinition> for Tool {
    fn from(t: ToolDefinition) -> Self {
        Self::Custom(t)
    }
}

impl From<AdvisorTool> for Tool {
    fn from(t: AdvisorTool) -> Self {
        Self::Advisor(t)
    }
}

impl Tool {
    fn name(&self) -> Option<&str> {
        match self {
            Self::Custom(t) => Some(&t.name),
            Self::Advisor(_) => Some("advisor"),
            Self::Raw(v) => v.get("name").and_then(Value::as_str),
        }
    }

    fn cache_control(&self) -> Option<CacheControl> {
        match self {
            Self::Custom(t) => t.cache_control.clone(),
            Self::Advisor(_) => None,
            Self::Raw(v) => raw_cache_control(v),
        }
    }
}

fn raw_cache_control(v: &Value) -> Option<CacheControl> {
    v.get("cache_control")
        .and_then(|c| serde_json::from_value(c.clone()).ok())
}

/// Inside [`MessagesRequest`] it serializes with `"type": "text"` (test: src/types/request.rs::tests::serialized_request_has_no_sampling_fields).
/// Serialized on its own it has no `type` field (unchecked).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SystemBlock {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_control: Option<CacheControl>,
}

impl SystemBlock {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            cache_control: None,
        }
    }

    pub fn cached(mut self, cc: CacheControl) -> Self {
        self.cache_control = Some(cc);
        self
    }
}

#[derive(Serialize)]
struct SystemWire<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    text: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_control: Option<CacheControl>,
}

/// Empty `tools` and `system` and `None` fields are omitted. Fields serialize in the fixed order
/// tools, system, messages, the cache render order. There are no sampling fields
/// (test: src/types/request.rs::tests::serialized_request_has_no_sampling_fields).
/// A value from [`MessagesRequest::builder`] passed [`MessagesRequest::validate`]; a deserialized
/// or hand-edited one must be validated before sending (unchecked).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MessagesRequest {
    pub model: Model,
    pub max_tokens: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<Tool>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        serialize_with = "ser_system",
        deserialize_with = "de_system"
    )]
    pub system: Vec<SystemBlock>,
    #[serde(default)]
    pub messages: Vec<Message>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_choice: Option<ToolChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<ThinkingParam>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_config: Option<OutputConfig>,
    /// Counts as a breakpoint and renders last (test: src/types/request.rs::tests::five_breakpoints_rejected, src/types/request.rs::tests::ttl_1h_after_5m_rejected).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_control: Option<CacheControl>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream: Option<bool>,
}

fn ser_system<S: serde::Serializer>(
    blocks: &[SystemBlock],
    s: S,
) -> std::result::Result<S::Ok, S::Error> {
    s.collect_seq(blocks.iter().map(|b| SystemWire {
        kind: "text",
        text: &b.text,
        cache_control: b.cache_control.clone(),
    }))
}

fn de_system<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Vec<SystemBlock>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Sys {
        Text(String),
        Blocks(Vec<SystemBlock>),
    }
    Ok(match Sys::deserialize(d)? {
        Sys::Text(t) => vec![SystemBlock::text(t)],
        Sys::Blocks(b) => b,
    })
}

fn invalid(reason: impl Into<String>) -> Error {
    Error::InvalidRequest(reason.into())
}

/// Includes breakpoints nested in tool_result content (test: src/types/request.rs::tests::nested_tool_result_breakpoint_counted).
fn block_breakpoints(b: &ContentBlock, out: &mut Vec<CacheControl>) {
    match b {
        ContentBlock::Text(x) => out.extend(x.cache_control.clone()),
        ContentBlock::Image(x) => out.extend(x.cache_control.clone()),
        ContentBlock::ToolUse(x) => out.extend(x.cache_control.clone()),
        ContentBlock::ToolResult(x) => {
            out.extend(x.cache_control.clone());
            if let ToolResultContent::Blocks(inner) = &x.content {
                for i in inner {
                    block_breakpoints(i, out);
                }
            }
        }
        ContentBlock::Unknown(r) => out.extend(raw_cache_control(&r.0)),
        _ => {}
    }
}

fn is_advisor_result(b: &ContentBlock) -> bool {
    match b {
        ContentBlock::Unknown(r) => r.block_type() == Some("advisor_tool_result"),
        ContentBlock::ToolResult(x) => match &x.content {
            ToolResultContent::Blocks(inner) => inner.iter().any(is_advisor_result),
            _ => false,
        },
        _ => false,
    }
}

impl MessagesRequest {
    pub fn builder(model: Model, max_tokens: u32) -> MessagesRequestBuilder {
        MessagesRequestBuilder {
            req: Self {
                model,
                max_tokens,
                tools: Vec::new(),
                system: Vec::new(),
                messages: Vec::new(),
                tool_choice: None,
                thinking: None,
                output_config: None,
                cache_control: None,
                metadata: None,
                stream: None,
            },
        }
    }

    /// Render order: tools, system, messages, top-level (test: src/types/request.rs::tests::ttl_1h_after_5m_rejected).
    fn breakpoints(&self) -> Vec<CacheControl> {
        let mut out = Vec::new();
        out.extend(self.tools.iter().filter_map(Tool::cache_control));
        out.extend(self.system.iter().filter_map(|s| s.cache_control.clone()));
        for m in &self.messages {
            for b in &m.content {
                block_breakpoints(b, &mut out);
            }
        }
        out.extend(self.cache_control.clone());
        out
    }

    /// Client-side checks, each failing as `Error::InvalidRequest`. The last message is not an assistant text turn, though a trailing tool_use or server-tool turn is allowed (test: src/types/request.rs::tests::assistant_text_prefill_rejected).
    /// `tool_choice` is sendable (test: src/types/request.rs::tests::unknown_tool_choice_rejected).
    /// Tool names are unique (test: src/types/request.rs::tests::duplicate_tool_names_rejected).
    /// An advisor tool passes `validate_pair` (test: src/types/request.rs::tests::advisor_pair_validated_on_build); its `caching` is sendable (unchecked).
    /// At most 4 breakpoints (test: src/types/request.rs::tests::five_breakpoints_rejected).
    /// Every breakpoint is sendable (test: src/types/request.rs::tests::unknown_ttl_breakpoint_rejected).
    /// No 1h breakpoint after a 5m one in render order, a missing ttl counting as 5m (test: src/types/request.rs::tests::ttl_1h_after_5m_rejected).
    pub fn validate(&self) -> Result<()> {
        let Some(last) = self.messages.last() else {
            return Err(invalid("messages must not be empty"));
        };
        if last.role == Role::Assistant
            && matches!(last.content.last(), Some(ContentBlock::Text(_)))
        {
            return Err(invalid(
                "the last message is an assistant text turn (prefill is not supported)",
            ));
        }
        if let Some(tc) = &self.tool_choice
            && !tc.is_sendable()
        {
            return Err(invalid("tool_choice is not sendable (forced or unknown)"));
        }

        let mut names = HashSet::new();
        for t in &self.tools {
            if let Tool::Advisor(a) = t {
                validate_pair(&self.model, &a.model)?;
                if let Some(c) = &a.caching
                    && !c.is_sendable()
                {
                    return Err(invalid("advisor caching is not sendable"));
                }
            }
            if let Some(n) = t.name()
                && !names.insert(n)
            {
                return Err(invalid(format!("duplicate tool name `{n}`")));
            }
        }

        let bps = self.breakpoints();
        if bps.len() > MAX_BREAKPOINTS {
            return Err(invalid(format!(
                "{} cache breakpoints, at most {MAX_BREAKPOINTS} allowed",
                bps.len()
            )));
        }
        let mut seen_5m = false;
        for bp in &bps {
            if !bp.is_sendable() {
                return Err(invalid(
                    "cache_control is not sendable (unknown kind or ttl)",
                ));
            }
            if bp.ttl == Some(CacheTtl::OneHour) {
                if seen_5m {
                    return Err(invalid("a 1h cache breakpoint follows a 5m one"));
                }
            } else {
                seen_5m = true;
            }
        }
        Ok(())
    }

    /// Sorted and deduplicated (unchecked). Contains `ADVISOR_BETA` for an Advisor tool or an advisor_tool_result block (test: src/types/request.rs::tests::required_betas_include_advisor).
    pub fn required_betas(&self) -> Vec<&'static str> {
        let mut betas = Vec::new();
        let has_tool = self.tools.iter().any(|t| matches!(t, Tool::Advisor(_)));
        let has_result = self
            .messages
            .iter()
            .any(|m| m.content.iter().any(is_advisor_result));
        if has_tool || has_result {
            betas.push(ADVISOR_BETA);
        }
        betas.sort_unstable();
        betas.dedup();
        betas
    }
}

/// `build` runs [`MessagesRequest::validate`] (test: src/types/request.rs::tests::duplicate_tool_names_rejected).
#[derive(Debug, Clone)]
pub struct MessagesRequestBuilder {
    req: MessagesRequest,
}

impl MessagesRequestBuilder {
    pub fn system(mut self, block: SystemBlock) -> Self {
        self.req.system.push(block);
        self
    }

    pub fn message(mut self, message: Message) -> Self {
        self.req.messages.push(message);
        self
    }

    pub fn tool(mut self, tool: impl Into<Tool>) -> Self {
        self.req.tools.push(tool.into());
        self
    }

    pub fn tool_choice(mut self, choice: ToolChoice) -> Self {
        self.req.tool_choice = Some(choice);
        self
    }

    /// Sets `thinking` and `output_config.effort` (test: src/types/request.rs::tests::request_round_trips_serde).
    pub fn generation(mut self, g: GenerationConfig) -> Self {
        self.req.thinking = g.thinking();
        let oc = self.req.output_config.get_or_insert_with(Default::default);
        oc.effort = Some(g.effort());
        self
    }

    pub fn output_format(mut self, f: OutputFormat) -> Self {
        let oc = self.req.output_config.get_or_insert_with(Default::default);
        oc.format = Some(f);
        self
    }

    pub fn auto_cache(mut self, cc: CacheControl) -> Self {
        self.req.cache_control = Some(cc);
        self
    }

    pub fn build(self) -> Result<MessagesRequest> {
        self.req.validate()?;
        Ok(self.req)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ThinkingMode;
    use crate::types::cache::CacheKind;
    use aos_core::Effort;
    use serde_json::json;

    fn user(text: &str) -> Message {
        Message {
            role: Role::User,
            content: vec![ContentBlock::text(text)],
        }
    }

    fn cached_user(cc: CacheControl) -> Message {
        let mut b = ContentBlock::text("hi");
        if let Some(slot) = b.cache_control_mut() {
            *slot = Some(cc);
        }
        Message {
            role: Role::User,
            content: vec![b],
        }
    }

    fn one_hour() -> CacheControl {
        CacheControl {
            kind: CacheKind::Ephemeral,
            ttl: Some(CacheTtl::OneHour),
        }
    }

    fn base() -> MessagesRequestBuilder {
        MessagesRequest::builder(Model::Sonnet55, 1024).message(user("hi"))
    }

    fn with_bps(n: usize) -> Result<MessagesRequest> {
        let mut b = base();
        for _ in 0..n {
            b = b.message(cached_user(CacheControl::ephemeral()));
        }
        b.build()
    }

    #[test]
    fn serialized_request_has_no_sampling_fields() {
        let req = base()
            .system(SystemBlock::text("sys"))
            .tool(ToolDefinition::for_type::<()>("t", "d"))
            .build()
            .unwrap();
        let s = serde_json::to_string(&req).unwrap();
        for f in ["temperature", "top_p", "top_k", "budget_tokens"] {
            assert!(!s.contains(f), "{f} present");
        }
        let v: Value = serde_json::from_str(&s).unwrap();
        assert_eq!(v["system"][0], json!({"type": "text", "text": "sys"}));
        assert!(v.get("tool_choice").is_none());
        let (t, sy, m) = (
            s.find("\"tools\"").unwrap(),
            s.find("\"system\"").unwrap(),
            s.find("\"messages\"").unwrap(),
        );
        assert!(t < sy && sy < m);
    }

    #[test]
    fn four_breakpoints_accepted() {
        assert!(with_bps(4).is_ok());
    }

    #[test]
    fn five_breakpoints_rejected() {
        assert!(matches!(with_bps(5), Err(Error::InvalidRequest(_))));
        let r = base()
            .message(cached_user(CacheControl::ephemeral()))
            .message(cached_user(CacheControl::ephemeral()))
            .message(cached_user(CacheControl::ephemeral()))
            .message(cached_user(CacheControl::ephemeral()))
            .auto_cache(CacheControl::ephemeral())
            .build();
        assert!(r.is_err());
    }

    #[test]
    fn nested_tool_result_breakpoint_counted() {
        let mut inner = ContentBlock::text("x");
        if let Some(slot) = inner.cache_control_mut() {
            *slot = Some(CacheControl::ephemeral());
        }
        let nested: ContentBlock = serde_json::from_value(json!({
            "type": "tool_result", "tool_use_id": "t",
            "content": [serde_json::to_value(&inner).unwrap()]
        }))
        .unwrap();
        let m = Message {
            role: Role::User,
            content: vec![nested],
        };
        let ok = base().message(m.clone());
        let ok = ok
            .message(cached_user(CacheControl::ephemeral()))
            .message(cached_user(CacheControl::ephemeral()))
            .message(cached_user(CacheControl::ephemeral()))
            .build();
        assert!(ok.is_ok());
        let over = base()
            .message(m)
            .message(cached_user(CacheControl::ephemeral()))
            .message(cached_user(CacheControl::ephemeral()))
            .message(cached_user(CacheControl::ephemeral()))
            .message(cached_user(CacheControl::ephemeral()))
            .build();
        assert!(over.is_err());
    }

    #[test]
    fn ttl_1h_after_5m_rejected() {
        let bad = base()
            .system(SystemBlock::text("s").cached(CacheControl::ephemeral()))
            .message(cached_user(one_hour()))
            .build();
        assert!(matches!(bad, Err(Error::InvalidRequest(_))));
        let good = base()
            .system(SystemBlock::text("s").cached(one_hour()))
            .message(cached_user(CacheControl::ephemeral()))
            .build();
        assert!(good.is_ok());
        let bad_top = base()
            .message(cached_user(CacheControl::ephemeral()))
            .auto_cache(one_hour())
            .build();
        assert!(bad_top.is_err());
    }

    #[test]
    fn assistant_text_prefill_rejected() {
        let assistant = |blocks| Message {
            role: Role::Assistant,
            content: blocks,
        };
        let r = base()
            .message(assistant(vec![ContentBlock::text("{")]))
            .build();
        assert!(matches!(r, Err(Error::InvalidRequest(_))));
        let pause: ContentBlock =
            serde_json::from_value(json!({"type": "server_tool_use", "id": "s"})).unwrap();
        assert!(base().message(assistant(vec![pause])).build().is_ok());
        assert!(MessagesRequest::builder(Model::Opus55, 10).build().is_err());
    }

    #[test]
    fn advisor_pair_validated_on_build() {
        let good = AdvisorTool::new(&Model::Sonnet55, Model::Opus55).unwrap();
        assert!(base().tool(good.clone()).build().is_ok());
        let bad = MessagesRequest::builder(Model::Other("claude-unknown-9".into()), 10)
            .message(user("hi"))
            .tool(good)
            .build();
        assert!(matches!(bad, Err(Error::InvalidRequest(_))));
    }

    #[test]
    fn required_betas_include_advisor() {
        let plain = base().build().unwrap();
        assert!(plain.required_betas().is_empty());
        let adv = AdvisorTool::new(&Model::Sonnet55, Model::Opus55).unwrap();
        let req = base().tool(adv).tool(adv_dup_free()).build().unwrap();
        assert_eq!(req.required_betas(), vec![ADVISOR_BETA]);
        let result: ContentBlock =
            serde_json::from_value(json!({"type": "advisor_tool_result", "tool_use_id": "a"}))
                .unwrap();
        let req = base()
            .message(Message {
                role: Role::User,
                content: vec![result],
            })
            .build()
            .unwrap();
        assert_eq!(req.required_betas(), vec![ADVISOR_BETA]);
    }

    fn adv_dup_free() -> ToolDefinition {
        ToolDefinition::for_type::<()>("other", "d")
    }

    #[test]
    fn unknown_tool_choice_rejected() {
        let c: ToolChoice = serde_json::from_value(json!({"type": "any"})).unwrap();
        assert!(base().tool_choice(c).build().is_err());
        let ok = base().tool_choice(ToolChoice::None).build();
        assert!(ok.is_ok());
    }

    #[test]
    fn duplicate_tool_names_rejected() {
        let t = ToolDefinition::for_type::<()>("t", "d");
        assert!(base().tool(t.clone()).tool(t).build().is_err());
    }

    #[test]
    fn request_round_trips_serde() {
        let g =
            GenerationConfig::new(&Model::Sonnet55, Effort::Low, ThinkingMode::Default).unwrap();
        let req = base()
            .system(SystemBlock::text("sys").cached(CacheControl::ephemeral()))
            .tool(ToolDefinition::for_type::<()>("t", "d"))
            .tool(AdvisorTool::new(&Model::Sonnet55, Model::Opus55).unwrap())
            .tool(Tool::Raw(
                json!({"type": "web_search_20250305", "name": "web_search"}),
            ))
            .generation(g)
            .auto_cache(CacheControl::ephemeral())
            .build()
            .unwrap();
        let v = serde_json::to_value(&req).unwrap();
        assert_eq!(v["output_config"]["effort"], "low");
        let back: MessagesRequest = serde_json::from_value(v).unwrap();
        assert_eq!(back, req);
        assert!(matches!(back.tools[0], Tool::Custom(_)));
        assert!(matches!(back.tools[1], Tool::Advisor(_)));
        assert!(matches!(back.tools[2], Tool::Raw(_)));
    }

    #[test]
    fn unknown_ttl_breakpoint_rejected() {
        let cc: CacheControl =
            serde_json::from_value(json!({"type":"ephemeral","ttl":"24h"})).unwrap();
        let req = base().message(cached_user(cc)).build();
        assert!(matches!(req, Err(Error::InvalidRequest(_))));
    }
}
