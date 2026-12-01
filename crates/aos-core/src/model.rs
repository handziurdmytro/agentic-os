use std::fmt;

use serde::{Deserialize, Serialize};

/// The derived order is cheapest to strongest. (unchecked)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tier {
    /// claude-haiku-5-5
    Haiku,
    /// claude-sonnet-5-5
    Sonnet,
    /// claude-opus-5-5
    Opus,
    /// claude-fable-5-2
    Fable,
}

/// Thinking effort, sent as `output_config.effort`; the derived order is least to most effort.
/// (unchecked)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effort {
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

/// Fixed for the whole conversation (tools and top-level effort never change inside a node);
/// `advisor`, when set, is at least as capable as `tier`. (unchecked)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ModelChoice {
    pub tier: Tier,
    pub effort: Effort,
    /// `Some` only when the advisor tool is enabled.
    pub advisor: Option<Tier>,
}

/// `NoLlm` is the cheapest rung. (unchecked)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Rung {
    /// Deterministic tooling only (rustfmt, rg, cargo, scripts).
    NoLlm,
    Model(ModelChoice),
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum ModelRefError {
    #[error("invalid provider id {0:?}: must match ^[a-z][a-z0-9-]{{0,31}}$")]
    InvalidProviderId(String),
    #[error("model name must not be empty")]
    EmptyModel,
}

/// Matches `^[a-z][a-z0-9-]{0,31}$`, also when deserialized.
/// (test: src/model.rs::tests::provider_id_accepts_valid, src/model.rs::tests::provider_id_rejects_invalid, src/model.rs::tests::provider_id_deserialize_validates)
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ProviderId(String);

impl ProviderId {
    pub fn new(id: impl Into<String>) -> Result<Self, ModelRefError> {
        let id = id.into();
        let mut chars = id.chars();
        let valid = id.len() <= 32
            && chars.next().is_some_and(|c| c.is_ascii_lowercase())
            && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
        if valid {
            Ok(Self(id))
        } else {
            Err(ModelRefError::InvalidProviderId(id))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for ProviderId {
    type Error = ModelRefError;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl From<ProviderId> for String {
    fn from(id: ProviderId) -> String {
        id.0
    }
}

impl fmt::Display for ProviderId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// `model` is non-empty, also when deserialized; displayed as `provider/model`.
/// (test: src/model.rs::tests::model_ref_display_and_validation)
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "RawModelRef")]
pub struct ModelRef {
    pub provider: ProviderId,
    pub model: String,
}

#[derive(Deserialize)]
struct RawModelRef {
    provider: ProviderId,
    model: String,
}

impl TryFrom<RawModelRef> for ModelRef {
    type Error = ModelRefError;
    fn try_from(raw: RawModelRef) -> Result<Self, Self::Error> {
        Self::new(raw.provider, raw.model)
    }
}

impl ModelRef {
    pub fn new(provider: ProviderId, model: impl Into<String>) -> Result<Self, ModelRefError> {
        let model = model.into();
        if model.is_empty() {
            return Err(ModelRefError::EmptyModel);
        }
        Ok(Self { provider, model })
    }
}

impl fmt::Display for ModelRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.provider, self.model)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_id_accepts_valid() {
        for ok in ["a", "anthropic", "open-ai2", &"a".repeat(32)] {
            assert!(ProviderId::new(ok).is_ok(), "{ok}");
        }
    }

    #[test]
    fn provider_id_rejects_invalid() {
        for bad in ["", "1a", "-a", "A", "a_b", "a b", "é", &"a".repeat(33)] {
            assert!(ProviderId::new(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn provider_id_deserialize_validates() {
        assert!(serde_json::from_str::<ProviderId>("\"Bad\"").is_err());
        let id: ProviderId = serde_json::from_str("\"groq\"").unwrap();
        assert_eq!(serde_json::to_string(&id).unwrap(), "\"groq\"");
    }

    #[test]
    fn model_ref_display_and_validation() {
        let p = ProviderId::new("groq").unwrap();
        let m = ModelRef::new(p.clone(), "llama").unwrap();
        assert_eq!(m.to_string(), "groq/llama");
        assert_eq!(ModelRef::new(p, ""), Err(ModelRefError::EmptyModel));
        assert!(serde_json::from_str::<ModelRef>(r#"{"provider":"groq","model":""}"#).is_err());
        let back: ModelRef = serde_json::from_str(&serde_json::to_string(&m).unwrap()).unwrap();
        assert_eq!(back, m);
    }
}
