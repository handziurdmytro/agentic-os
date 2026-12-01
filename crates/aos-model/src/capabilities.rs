use serde::{Deserialize, Serialize};

use crate::chat::ChatRequest;
use crate::error::{Error, Result};

/// A `false` flag means a request hinting that feature is rejected with `Error::Unsupported`
/// (test: tests/seam.rs::unsupported_hint_rejected_before_send).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelCapabilities {
    /// Tokens.
    pub context_window: u32,
    /// Tokens.
    pub max_output: u32,
    pub tool_use: bool,
    pub effort: bool,
    pub prompt_cache: bool,
    pub advisor: bool,
    pub structured_output: bool,
    pub exact_token_count: bool,
}

impl ModelCapabilities {
    /// Names the first missing feature, checked in the order effort, output_schema, cache,
    /// advisor, tools (test: src/capabilities.rs::tests::names_first_missing_feature_in_order).
    pub fn check(&self, req: &ChatRequest) -> Result<()> {
        let missing = if req.effort.is_some() && !self.effort {
            Some("effort")
        } else if req.output_schema.is_some() && !self.structured_output {
            Some("output_schema")
        } else if !req.cache.is_empty() && !self.prompt_cache {
            Some("cache")
        } else if req.advisor.is_some() && !self.advisor {
            Some("advisor")
        } else if !req.tools.is_empty() && !self.tool_use {
            Some("tools")
        } else {
            None
        };
        match missing {
            Some(feature) => Err(Error::Unsupported {
                model: req.model.clone(),
                feature,
            }),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::{CacheHint, ChatMessage, Role, ToolSpec};
    use aos_core::{Effort, ModelRef, ProviderId};

    const NONE: ModelCapabilities = ModelCapabilities {
        context_window: 1000,
        max_output: 100,
        tool_use: false,
        effort: false,
        prompt_cache: false,
        advisor: false,
        structured_output: false,
        exact_token_count: false,
    };

    fn req() -> ChatRequest {
        ChatRequest {
            model: ModelRef::new(ProviderId::new("fake").unwrap(), "m").unwrap(),
            system: vec![],
            messages: vec![ChatMessage {
                role: Role::User,
                parts: vec![],
            }],
            tools: vec![],
            max_output_tokens: 1,
            effort: None,
            output_schema: None,
            cache: vec![],
            advisor: None,
        }
    }

    fn feature(r: &ChatRequest) -> &'static str {
        match NONE.check(r) {
            Err(Error::Unsupported { feature, .. }) => feature,
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn plain_request_passes() {
        assert!(NONE.check(&req()).is_ok());
    }

    #[test]
    fn names_first_missing_feature_in_order() {
        let mut r = req();
        r.tools = vec![ToolSpec {
            name: "t".into(),
            description: String::new(),
            input_schema: serde_json::Value::Null,
        }];
        assert_eq!(feature(&r), "tools");
        r.advisor = Some(r.model.clone());
        assert_eq!(feature(&r), "advisor");
        r.cache = vec![CacheHint { after_message: 0 }];
        assert_eq!(feature(&r), "cache");
        r.output_schema = Some(serde_json::json!({}));
        assert_eq!(feature(&r), "output_schema");
        r.effort = Some(Effort::High);
        assert_eq!(feature(&r), "effort");
    }
}
