//! Generation configuration: effort, thinking and structured output, validated per model.

use aos_core::Effort;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::Model;
use crate::schema::json_schema_for;
use crate::{Error, Result};

/// The `output_config` request object. Invariant: absent fields are omitted on the wire.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct OutputConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<Effort>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<OutputFormat>,
}

/// Structured-output format (ADR-0006). Invariant: `schema` is a JSON Schema object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[non_exhaustive]
pub enum OutputFormat {
    JsonSchema { schema: Value },
}

impl OutputFormat {
    /// A `json_schema` format for `T`, via [`json_schema_for`].
    pub fn for_type<T: schemars::JsonSchema>() -> Self {
        Self::JsonSchema {
            schema: json_schema_for::<T>(),
        }
    }
}

/// How thinking text is returned. Invariant: serializes to exactly the wire strings
/// `summarized` / `omitted`; `None` in [`ThinkingParam::Adaptive`] means the API default (omitted).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ThinkingDisplay {
    Summarized,
    Omitted,
}

/// The wire `thinking` parameter. Invariant: carries no token budget field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[non_exhaustive]
pub enum ThinkingParam {
    Adaptive {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display: Option<ThinkingDisplay>,
    },
    BetweenTools,
    Disabled,
}

/// Caller intent about thinking. Invariant: never sent on the wire; turned into a
/// [`ThinkingParam`] only by [`GenerationConfig::new`], which applies the per-model rules.
/// Serialized internally tagged by `mode` (`default`, `adaptive`, `off`) for configs and logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
#[non_exhaustive]
pub enum ThinkingMode {
    /// Leave `thinking` unset (model default).
    Default,
    Adaptive {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display: Option<ThinkingDisplay>,
    },
    /// Turn thinking off, as far as the model allows.
    Off,
}

/// Validated effort + thinking. Invariant: the pair is accepted by the model it was built for;
/// fields are private so invalid combinations cannot be constructed or deserialized.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawGenerationConfig")]
pub struct GenerationConfig {
    effort: Effort,
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking: Option<ThinkingParam>,
}

#[derive(Deserialize)]
struct RawGenerationConfig {
    effort: Effort,
    #[serde(default)]
    thinking: Option<ThinkingParam>,
}

impl TryFrom<RawGenerationConfig> for GenerationConfig {
    type Error = Error;

    /// Validated against the strictest model rule that applies to the parameter alone:
    /// `BetweenTools`/`Disabled` only at effort <= High.
    fn try_from(raw: RawGenerationConfig) -> Result<Self> {
        if matches!(
            raw.thinking,
            Some(ThinkingParam::BetweenTools | ThinkingParam::Disabled)
        ) && raw.effort > Effort::High
        {
            return Err(Error::InvalidRequest(format!(
                "thinking {:?} is not allowed at effort {:?}",
                raw.thinking, raw.effort
            )));
        }
        Ok(Self {
            effort: raw.effort,
            thinking: raw.thinking,
        })
    }
}

impl GenerationConfig {
    /// Builds the config for `model`, rejecting combinations the API answers with a 400.
    pub fn new(model: &Model, effort: Effort, mode: ThinkingMode) -> Result<Self> {
        let off_low = |p: ThinkingParam| -> Result<Option<ThinkingParam>> {
            if effort <= Effort::High {
                Ok(Some(p))
            } else {
                Err(Error::InvalidRequest(format!(
                    "thinking off on {model} requires effort <= high, got {effort:?}"
                )))
            }
        };
        let thinking = match mode {
            ThinkingMode::Default => None,
            ThinkingMode::Adaptive { display } => Some(ThinkingParam::Adaptive { display }),
            ThinkingMode::Off => match model {
                Model::Sonnet55 => off_low(ThinkingParam::BetweenTools)?,
                Model::Haiku55 => off_low(ThinkingParam::Disabled)?,
                Model::Other(_) => Some(ThinkingParam::Disabled),
                _ => {
                    return Err(Error::InvalidRequest(format!(
                        "thinking cannot be turned off on {model}"
                    )));
                }
            },
        };
        Ok(Self { effort, thinking })
    }

    pub fn effort(&self) -> Effort {
        self.effort
    }

    pub fn thinking(&self) -> Option<ThinkingParam> {
        self.thinking
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn off(m: &Model, e: Effort) -> Result<GenerationConfig> {
        GenerationConfig::new(m, e, ThinkingMode::Off)
    }

    #[test]
    fn opus_rejects_thinking_off() {
        assert!(matches!(
            off(&Model::Opus55, Effort::Low),
            Err(Error::InvalidRequest(_))
        ));
    }

    #[test]
    fn sonnet_off_is_between_tools_at_high_or_below() {
        for e in [Effort::Low, Effort::Medium, Effort::High] {
            let c = off(&Model::Sonnet55, e).unwrap();
            assert_eq!(c.thinking(), Some(ThinkingParam::BetweenTools));
            assert_eq!(
                serde_json::to_value(c.thinking()).unwrap(),
                json!({"type": "between_tools"})
            );
        }
    }

    #[test]
    fn sonnet_off_rejected_above_high() {
        for e in [Effort::Xhigh, Effort::Max] {
            assert!(off(&Model::Sonnet55, e).is_err());
        }
    }

    #[test]
    fn haiku_off_is_disabled_at_high_or_below() {
        let c = off(&Model::Haiku55, Effort::High).unwrap();
        assert_eq!(c.thinking(), Some(ThinkingParam::Disabled));
        assert!(off(&Model::Haiku55, Effort::Xhigh).is_err());
    }

    #[test]
    fn fable_default_omits_thinking() {
        let c =
            GenerationConfig::new(&Model::Fable52, Effort::High, ThinkingMode::Default).unwrap();
        assert_eq!(c.thinking(), None);
        let v = serde_json::to_value(c).unwrap();
        assert!(v.get("thinking").is_none());
        assert!(off(&Model::Fable52, Effort::Low).is_err());
        assert!(off(&Model::Mythos52, Effort::Low).is_err());
        assert_eq!(
            off(&Model::Other("x".into()), Effort::Max)
                .unwrap()
                .thinking(),
            Some(ThinkingParam::Disabled)
        );
    }

    #[test]
    fn effort_always_serialized() {
        for m in [Model::Opus55, Model::Haiku55, Model::Other("x".into())] {
            let c = GenerationConfig::new(&m, Effort::Medium, ThinkingMode::Default).unwrap();
            assert_eq!(serde_json::to_value(c).unwrap()["effort"], "medium");
        }
        let c = GenerationConfig::new(
            &Model::Opus55,
            Effort::Low,
            ThinkingMode::Adaptive {
                display: Some(ThinkingDisplay::Omitted),
            },
        )
        .unwrap();
        assert_eq!(
            serde_json::to_value(c).unwrap(),
            json!({"effort": "low", "thinking": {"type": "adaptive", "display": "omitted"}})
        );
    }

    #[test]
    fn deserialize_rejects_invalid_combo() {
        let bad = json!({"effort": "max", "thinking": {"type": "disabled"}});
        assert!(serde_json::from_value::<GenerationConfig>(bad).is_err());
        let ok = json!({"effort": "high", "thinking": {"type": "disabled"}});
        assert!(serde_json::from_value::<GenerationConfig>(ok).is_ok());
    }

    #[test]
    fn thinking_mode_round_trips() {
        let cases = [
            (ThinkingMode::Default, json!({"mode": "default"})),
            (ThinkingMode::Off, json!({"mode": "off"})),
            (
                ThinkingMode::Adaptive { display: None },
                json!({"mode": "adaptive"}),
            ),
            (
                ThinkingMode::Adaptive {
                    display: Some(ThinkingDisplay::Summarized),
                },
                json!({"mode": "adaptive", "display": "summarized"}),
            ),
        ];
        for (mode, wire) in cases {
            assert_eq!(serde_json::to_value(mode).unwrap(), wire);
            assert_eq!(serde_json::from_value::<ThinkingMode>(wire).unwrap(), mode);
        }
    }

    #[test]
    fn output_config_wire_shape() {
        let o = OutputConfig {
            effort: Some(Effort::High),
            format: None,
        };
        assert_eq!(serde_json::to_value(o).unwrap(), json!({"effort": "high"}));
    }
}
