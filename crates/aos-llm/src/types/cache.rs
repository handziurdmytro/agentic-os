//! Prompt-cache control types.

use serde::{Deserialize, Serialize};

/// A `cache_control` breakpoint. Invariant: serializes as `{"type":"ephemeral"}` plus `ttl` only
/// when `ttl` is `Some`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheControl {
    #[serde(rename = "type")]
    pub kind: CacheKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl: Option<CacheTtl>,
}

impl CacheControl {
    /// Ephemeral breakpoint with the API default TTL.
    pub fn ephemeral() -> Self {
        Self {
            kind: CacheKind::Ephemeral,
            ttl: None,
        }
    }
}

/// Cache breakpoint kind. Invariant: the API currently defines only `ephemeral`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum CacheKind {
    Ephemeral,
    #[serde(other)]
    Unknown,
}

/// Cache lifetime. Invariant: wire form is exactly `"5m"` or `"1h"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum CacheTtl {
    #[serde(rename = "5m")]
    FiveMinutes,
    #[serde(rename = "1h")]
    OneHour,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cache_ttl_serializes_5m_1h() {
        let mut cc = CacheControl::ephemeral();
        assert_eq!(
            serde_json::to_value(cc).unwrap(),
            json!({"type": "ephemeral"})
        );
        cc.ttl = Some(CacheTtl::FiveMinutes);
        assert_eq!(
            serde_json::to_value(cc).unwrap(),
            json!({"type": "ephemeral", "ttl": "5m"})
        );
        cc.ttl = Some(CacheTtl::OneHour);
        let v = serde_json::to_value(cc).unwrap();
        assert_eq!(v, json!({"type": "ephemeral", "ttl": "1h"}));
        assert_eq!(serde_json::from_value::<CacheControl>(v).unwrap(), cc);
    }
}
