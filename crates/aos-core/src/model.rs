//! Model tiers, effort levels and routing-ladder rungs (kb/decisions/ADR-0004).

use std::fmt;

use serde::{Deserialize, Serialize};

/// Model family. Invariant: the derived order is cheapest → strongest.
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

/// Thinking effort (`output_config.effort`). Invariant: the derived order is least → most effort.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effort {
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

/// A model configuration for one node conversation. Invariant: fixed for the whole conversation
/// (tools and top-level effort never change inside a node); `advisor`, when set, is at least as
/// capable as `tier`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ModelChoice {
    /// Executor model family.
    pub tier: Tier,
    /// Executor effort.
    pub effort: Effort,
    /// Advisor model family, if the advisor tool is enabled.
    pub advisor: Option<Tier>,
}

/// One rung of the routing ladder. Invariant: `NoLlm` is the cheapest rung.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Rung {
    /// T0: deterministic tooling only (rustfmt, rg, cargo, scripts).
    NoLlm,
    Model(ModelChoice),
}

/// Error raised when a [`ProviderId`] or [`ModelRef`] is malformed.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum ModelRefError {
    /// A provider id not matching `^[a-z][a-z0-9-]{0,31}$`.
    #[error("invalid provider id {0:?}: must match ^[a-z][a-z0-9-]{{0,31}}$")]
    InvalidProviderId(String),
    /// A model name that is empty.
    #[error("model name must not be empty")]
    EmptyModel,
}

/// Provider identifier. Invariant: matches `^[a-z][a-z0-9-]{0,31}$`; checked on construction and
/// on deserialization.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ProviderId(String);

impl ProviderId {
    /// Validates and wraps `id`.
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

/// A model on a specific provider. Invariant: `model` is non-empty; displayed as
/// `provider/model`.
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
    /// Fails with [`ModelRefError::EmptyModel`] when `model` is empty.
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
