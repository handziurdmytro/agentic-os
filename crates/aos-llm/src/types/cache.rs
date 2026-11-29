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

    /// `true` when neither `kind` nor `ttl` is `Unknown`, i.e. the value may appear in a request.
    pub fn is_sendable(&self) -> bool {
        self.kind != CacheKind::Unknown && self.ttl.is_none_or(|t| t.is_sendable())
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

/// Cache lifetime. Invariant: wire form is `"5m"` or `"1h"`; any other TTL deserializes to
/// `Unknown`, which must never be sent (see `is_sendable`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum CacheTtl {
    #[serde(rename = "5m")]
    FiveMinutes,
    #[serde(rename = "1h")]
    OneHour,
    #[serde(other)]
    Unknown,
}

impl CacheTtl {
    /// `true` for the TTLs the API accepts in a request; `false` for `Unknown`.
    pub fn is_sendable(&self) -> bool {
        !matches!(self, Self::Unknown)
    }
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

    #[test]
    fn cache_ttl_unknown_deserializes() {
        let cc: CacheControl =
            serde_json::from_value(json!({"type":"ephemeral","ttl":"24h"})).unwrap();
        assert_eq!(cc.ttl, Some(CacheTtl::Unknown));
    }

    #[test]
    fn cache_control_unknown_not_sendable() {
        assert!(CacheControl::ephemeral().is_sendable());
        let five: CacheControl =
            serde_json::from_value(json!({"type":"ephemeral","ttl":"5m"})).unwrap();
        assert!(five.is_sendable());
        let unknown_ttl: CacheControl =
            serde_json::from_value(json!({"type":"ephemeral","ttl":"24h"})).unwrap();
        assert!(!unknown_ttl.is_sendable());
        let unknown_kind: CacheControl =
            serde_json::from_value(json!({"type":"persistent"})).unwrap();
        assert_eq!(unknown_kind.kind, CacheKind::Unknown);
        assert!(!unknown_kind.is_sendable());
    }
}
