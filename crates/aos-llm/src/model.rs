//! Model ids and per-model capabilities.

use std::fmt;

use aos_core::{Effort, Tier};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A model id. Invariant: serializes as the API id string; any id not known here round-trips
/// unchanged through `Other`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Model {
    Fable52,
    Mythos52,
    Opus55,
    Sonnet55,
    Haiku55,
    Other(String),
}

impl Model {
    /// The API id string.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Fable52 => "claude-fable-5-2",
            Self::Mythos52 => "claude-mythos-5-2",
            Self::Opus55 => "claude-opus-5-5",
            Self::Sonnet55 => "claude-sonnet-5-5",
            Self::Haiku55 => "claude-haiku-5-5",
            Self::Other(s) => s,
        }
    }

    /// Parses an id; unknown ids become `Other`, unchanged.
    pub fn from_id(id: &str) -> Self {
        match id {
            "claude-fable-5-2" => Self::Fable52,
            "claude-mythos-5-2" => Self::Mythos52,
            "claude-opus-5-5" => Self::Opus55,
            "claude-sonnet-5-5" => Self::Sonnet55,
            "claude-haiku-5-5" => Self::Haiku55,
            other => Self::Other(other.to_owned()),
        }
    }

    /// The effort the API applies when none is sent; `None` for unknown models.
    pub fn default_effort(&self) -> Option<Effort> {
        match self {
            Self::Opus55 | Self::Haiku55 => Some(Effort::Medium),
            Self::Sonnet55 | Self::Fable52 | Self::Mythos52 => Some(Effort::High),
            Self::Other(_) => None,
        }
    }
}

impl From<Tier> for Model {
    fn from(t: Tier) -> Self {
        match t {
            Tier::Haiku => Self::Haiku55,
            Tier::Sonnet => Self::Sonnet55,
            Tier::Opus => Self::Opus55,
            Tier::Fable => Self::Fable52,
        }
    }
}

impl fmt::Display for Model {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for Model {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for Model {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Ok(Self::from_id(&s))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_ids_round_trip() {
        for (m, id) in [
            (Model::Fable52, "claude-fable-5-2"),
            (Model::Mythos52, "claude-mythos-5-2"),
            (Model::Opus55, "claude-opus-5-5"),
            (Model::Sonnet55, "claude-sonnet-5-5"),
            (Model::Haiku55, "claude-haiku-5-5"),
        ] {
            let v = serde_json::to_value(&m).unwrap();
            assert_eq!(v, serde_json::json!(id));
            assert_eq!(serde_json::from_value::<Model>(v).unwrap(), m);
            assert_eq!(m.as_str(), id);
        }
    }

    #[test]
    fn unknown_id_is_other() {
        let m: Model = serde_json::from_str("\"claude-future-9\"").unwrap();
        assert_eq!(m, Model::Other("claude-future-9".into()));
        assert_eq!(serde_json::to_string(&m).unwrap(), "\"claude-future-9\"");
        assert_eq!(m.default_effort(), None);
    }

    #[test]
    fn from_tier_maps_ladder_models() {
        assert_eq!(Model::from(Tier::Haiku), Model::Haiku55);
        assert_eq!(Model::from(Tier::Sonnet), Model::Sonnet55);
        assert_eq!(Model::from(Tier::Opus), Model::Opus55);
        assert_eq!(Model::from(Tier::Fable), Model::Fable52);
    }

    #[test]
    fn default_efforts() {
        assert_eq!(Model::Opus55.default_effort(), Some(Effort::Medium));
        assert_eq!(Model::Haiku55.default_effort(), Some(Effort::Medium));
        assert_eq!(Model::Sonnet55.default_effort(), Some(Effort::High));
        assert_eq!(Model::Fable52.default_effort(), Some(Effort::High));
        assert_eq!(Model::Mythos52.default_effort(), Some(Effort::High));
    }
}
