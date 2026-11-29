//! The advisor server tool: the executor/advisor pairing table, the typed tool definition, and
//! opaque handling of encrypted advice (kb/gotchas/api-advisor-pairing.md).

use crate::model::Model;
use crate::types::cache::CacheControl;
use crate::{Error, Result};
use serde::{Deserialize, Serialize};

/// Value of the `anthropic-beta` header that enables the advisor tool.
pub const ADVISOR_BETA: &str = "advisor-tool-2026-03-01";

const ADVISOR_TOOL_TYPE: &str = "advisor_20260301";
const ADVISOR_TOOL_NAME: &str = "advisor";

const SONNET_55_ADVISORS: &[&str] = &[
    "claude-mythos-5-2",
    "claude-fable-5-2",
    "claude-mythos-5-1",
    "claude-fable-5-1",
    "claude-mythos-5",
    "claude-fable-5",
    "claude-opus-5-5",
    "claude-opus-5",
    "claude-sonnet-5-5",
];

const FABLE_MYTHOS_52_ADVISORS: &[&str] = &["claude-mythos-5-2", "claude-fable-5-2"];

const FABLE_MYTHOS_51_ADVISORS: &[&str] = &[
    "claude-mythos-5-2",
    "claude-fable-5-2",
    "claude-mythos-5-1",
    "claude-fable-5-1",
];

const OPUS_5_ADVISORS: &[&str] = &[
    "claude-mythos-5-2",
    "claude-fable-5-2",
    "claude-mythos-5-1",
    "claude-fable-5-1",
    "claude-mythos-5",
    "claude-fable-5",
    "claude-opus-5-5",
    "claude-opus-5",
];

const SONNET_5_AND_HAIKU_ADVISORS: &[&str] = &[
    "claude-mythos-5-2",
    "claude-fable-5-2",
    "claude-mythos-5-1",
    "claude-fable-5-1",
    "claude-mythos-5",
    "claude-fable-5",
    "claude-opus-5-5",
    "claude-opus-5",
    "claude-opus-4-8",
    "claude-opus-4-7",
    "claude-sonnet-5-5",
    "claude-sonnet-5",
    "claude-haiku-5-5",
];

/// Allowed advisor ids per executor id (Anthropic API reference, cached 2026-11-03). Invariant:
/// an executor absent from this table has no allowed advisor, so it is rejected.
const PAIRINGS: &[(&str, &[&str])] = &[
    ("claude-sonnet-5-5", SONNET_55_ADVISORS),
    ("claude-fable-5-2", FABLE_MYTHOS_52_ADVISORS),
    ("claude-mythos-5-2", FABLE_MYTHOS_52_ADVISORS),
    ("claude-fable-5-1", FABLE_MYTHOS_51_ADVISORS),
    ("claude-mythos-5-1", FABLE_MYTHOS_51_ADVISORS),
    ("claude-opus-5-5", OPUS_5_ADVISORS),
    ("claude-opus-5", OPUS_5_ADVISORS),
    ("claude-fable-5", OPUS_5_ADVISORS),
    ("claude-mythos-5", OPUS_5_ADVISORS),
    ("claude-sonnet-5", SONNET_5_AND_HAIKU_ADVISORS),
    ("claude-haiku-5-5", SONNET_5_AND_HAIKU_ADVISORS),
];

/// Checks that `advisor` may advise `executor`. Invariant: `Ok` only when the pair is in the
/// pairing table; an unknown executor is always rejected. Errors are [`Error::InvalidRequest`]
/// and name both ids.
pub fn validate_pair(executor: &Model, advisor: &Model) -> Result<()> {
    let executor_id = executor.as_str();
    let advisor_id = advisor.as_str();
    match PAIRINGS.iter().find(|(id, _)| *id == executor_id) {
        Some((_, allowed)) if allowed.contains(&advisor_id) => Ok(()),
        Some(_) => Err(Error::InvalidRequest(format!(
            "advisor {advisor_id} is not allowed with executor {executor_id}"
        ))),
        None => Err(Error::InvalidRequest(format!(
            "executor {executor_id} has no advisor pairing (advisor {advisor_id})"
        ))),
    }
}

/// True when the advisor's advice comes back as opaque `advisor_redacted_result` content that must
/// be replayed verbatim and never parsed.
pub fn advice_is_encrypted(advisor: &Model) -> bool {
    let id = advisor.as_str();
    matches!(
        id,
        "claude-opus-5-5" | "claude-opus-5" | "claude-sonnet-5-5" | "claude-haiku-5-5"
    ) || is_family_version(id, "fable")
        || is_family_version(id, "mythos")
}

/// True for `claude-<family>-5` and `claude-<family>-5-<minor>` only, so `claude-fable-50` does not
/// match.
fn is_family_version(id: &str, family: &str) -> bool {
    id.strip_prefix("claude-")
        .and_then(|rest| rest.strip_prefix(family))
        .and_then(|rest| rest.strip_prefix("-5"))
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
}

/// The advisor server tool definition. Invariant: built by [`AdvisorTool::new`], the advisor is
/// allowed for its executor per [`validate_pair`]. A deserialized value is checked only for its
/// `type` and `name`; re-run [`validate_pair`] before sending it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "AdvisorWire", into = "AdvisorWire")]
pub struct AdvisorTool {
    pub model: Model,
    pub max_uses: Option<u32>,
    pub max_tokens: Option<u32>,
    pub caching: Option<CacheControl>,
}

impl AdvisorTool {
    /// The tool with `advisor` and no limits or caching. Fails when [`validate_pair`] rejects the
    /// pair, before any request is built.
    pub fn new(executor: &Model, advisor: Model) -> Result<Self> {
        validate_pair(executor, &advisor)?;
        Ok(Self {
            model: advisor,
            max_uses: None,
            max_tokens: None,
            caching: None,
        })
    }
}

/// Wire form of [`AdvisorTool`]. Invariant: `kind` and `name` are the fixed advisor values after
/// a successful conversion.
#[derive(Serialize, Deserialize)]
struct AdvisorWire {
    #[serde(rename = "type")]
    kind: String,
    name: String,
    model: Model,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_uses: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    caching: Option<CacheControl>,
}

impl From<AdvisorTool> for AdvisorWire {
    fn from(t: AdvisorTool) -> Self {
        Self {
            kind: ADVISOR_TOOL_TYPE.to_owned(),
            name: ADVISOR_TOOL_NAME.to_owned(),
            model: t.model,
            max_uses: t.max_uses,
            max_tokens: t.max_tokens,
            caching: t.caching,
        }
    }
}

impl TryFrom<AdvisorWire> for AdvisorTool {
    type Error = Error;

    fn try_from(w: AdvisorWire) -> Result<Self> {
        if w.kind != ADVISOR_TOOL_TYPE || w.name != ADVISOR_TOOL_NAME {
            return Err(Error::InvalidRequest(
                "not an advisor tool definition".into(),
            ));
        }
        Ok(Self {
            model: w.model,
            max_uses: w.max_uses,
            max_tokens: w.max_tokens,
            caching: w.caching,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Error;
    use crate::types::cache::CacheControl;
    use crate::types::content::ContentBlock;
    use serde_json::json;

    #[test]
    fn beta_constant_value() {
        assert_eq!(ADVISOR_BETA, "advisor-tool-2026-03-01");
    }

    #[test]
    fn advisor_tool_serializes_wire_shape() {
        let tool = AdvisorTool::new(&Model::Sonnet55, Model::Opus55).unwrap();
        let v = serde_json::to_value(&tool).unwrap();
        assert_eq!(
            v,
            json!({
                "type": "advisor_20260301",
                "name": "advisor",
                "model": "claude-opus-5-5"
            })
        );
        assert_eq!(serde_json::from_value::<AdvisorTool>(v).unwrap(), tool);

        let mut full = tool.clone();
        full.max_uses = Some(3);
        full.max_tokens = Some(1024);
        full.caching = Some(CacheControl::ephemeral());
        let v = serde_json::to_value(&full).unwrap();
        assert_eq!(
            v,
            json!({
                "type": "advisor_20260301",
                "name": "advisor",
                "model": "claude-opus-5-5",
                "max_uses": 3,
                "max_tokens": 1024,
                "caching": {"type": "ephemeral"}
            })
        );
        assert_eq!(serde_json::from_value::<AdvisorTool>(v).unwrap(), full);
    }

    #[test]
    fn advisor_tool_rejects_wrong_type() {
        let v =
            json!({"type": "web_search_20250305", "name": "advisor", "model": "claude-opus-5-5"});
        assert!(serde_json::from_value::<AdvisorTool>(v).is_err());
    }

    #[test]
    fn sonnet_55_accepts_opus_55() {
        assert!(validate_pair(&Model::Sonnet55, &Model::Opus55).is_ok());
        assert!(AdvisorTool::new(&Model::Sonnet55, Model::Opus55).is_ok());
    }

    #[test]
    fn sonnet_55_rejects_opus_48_and_sonnet_5() {
        for advisor in ["claude-opus-4-8", "claude-sonnet-5"] {
            let advisor_model = Model::Other(advisor.into());
            let err = validate_pair(&Model::Sonnet55, &advisor_model).unwrap_err();
            let Error::InvalidRequest(msg) = &err else {
                panic!("not an InvalidRequest: {err:?}")
            };
            assert!(msg.contains("claude-sonnet-5-5"), "executor missing: {msg}");
            assert!(msg.contains(advisor), "advisor missing: {msg}");
            assert!(AdvisorTool::new(&Model::Sonnet55, advisor_model).is_err());
        }
    }

    #[test]
    fn fable_52_accepts_only_fable_mythos_52() {
        let fable = Model::Fable52;
        let mythos = Model::Mythos52;
        assert!(validate_pair(&fable, &fable).is_ok());
        assert!(validate_pair(&fable, &mythos).is_ok());
        assert!(validate_pair(&mythos, &fable).is_ok());
        assert!(validate_pair(&mythos, &mythos).is_ok());
        for advisor in [
            Model::Opus55,
            Model::Sonnet55,
            Model::Haiku55,
            Model::Other("claude-opus-5".into()),
            Model::Other("claude-fable-5-1".into()),
        ] {
            assert!(
                validate_pair(&fable, &advisor).is_err(),
                "{advisor} accepted"
            );
        }
    }

    #[test]
    fn unknown_executor_rejected() {
        for executor in [
            Model::Other("claude-future-9".into()),
            Model::Other("claude-opus-4-8".into()),
        ] {
            let err = validate_pair(&executor, &Model::Opus55).unwrap_err();
            assert!(matches!(err, Error::InvalidRequest(_)), "{err:?}");
        }
    }

    #[test]
    fn ladder_advisor_rung_is_valid() {
        // The one ladder rung with an advisor (ADR-0004): sonnet/medium + opus-5-5. aos-llm cannot
        // import aos-router::LADDER, so the rung is spelled out here.
        let executor = Model::from(aos_core::Tier::Sonnet);
        let advisor = Model::from(aos_core::Tier::Opus);
        assert_eq!(executor, Model::Sonnet55);
        assert_eq!(advisor, Model::Opus55);
        assert!(AdvisorTool::new(&executor, advisor).is_ok());
    }

    #[test]
    fn encrypted_advice_models() {
        for m in [
            Model::Opus55,
            Model::Sonnet55,
            Model::Haiku55,
            Model::Fable52,
            Model::Mythos52,
            Model::Other("claude-opus-5".into()),
            Model::Other("claude-fable-5".into()),
            Model::Other("claude-fable-5-1".into()),
            Model::Other("claude-mythos-5".into()),
            Model::Other("claude-mythos-5-1".into()),
        ] {
            assert!(advice_is_encrypted(&m), "{m} should be encrypted");
        }
        for m in [
            Model::Other("claude-opus-4-8".into()),
            Model::Other("claude-sonnet-5".into()),
            Model::Other("claude-fable-50".into()),
        ] {
            assert!(!advice_is_encrypted(&m), "{m} should not be encrypted");
        }
    }

    #[test]
    fn advisor_redacted_result_round_trips_opaque() {
        let v = json!({
            "type": "advisor_tool_result",
            "tool_use_id": "srvtoolu_01",
            "content": {
                "type": "advisor_redacted_result",
                "encrypted_content": "EuYBopaque=="
            }
        });
        let block: ContentBlock = serde_json::from_value(v.clone()).unwrap();
        assert!(matches!(block, ContentBlock::Unknown(_)), "{block:?}");
        assert_eq!(serde_json::to_value(&block).unwrap(), v);
    }
}
