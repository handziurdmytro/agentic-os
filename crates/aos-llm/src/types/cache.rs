use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// `ttl` is serialized only when `Some` (test: src/types/cache.rs::tests::cache_ttl_serializes_5m_1h).
/// An unknown kind or ttl string is kept verbatim and re-serialized unchanged
/// (test: src/types/cache.rs::tests::unknown_kind_round_trips_verbatim, src/types/cache.rs::tests::unknown_ttl_round_trips_verbatim).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheControl {
    #[serde(rename = "type")]
    pub kind: CacheKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl: Option<CacheTtl>,
}

impl CacheControl {
    pub fn ephemeral() -> Self {
        Self {
            kind: CacheKind::Ephemeral,
            ttl: None,
        }
    }

    /// `false` when `kind` or `ttl` is `Unknown` (test: src/types/cache.rs::tests::cache_control_unknown_not_sendable).
    pub fn is_sendable(&self) -> bool {
        self.kind.is_sendable() && self.ttl.as_ref().is_none_or(|t| t.is_sendable())
    }
}

/// `"ephemeral"` is the only known kind; any other string is held verbatim in `Unknown` and
/// serializes back unchanged (test: src/types/cache.rs::tests::unknown_kind_round_trips_verbatim).
/// `Unknown` must never be sent (test: src/types/cache.rs::tests::cache_control_unknown_not_sendable).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum CacheKind {
    Ephemeral,
    Unknown(String),
}

impl CacheKind {
    pub fn is_sendable(&self) -> bool {
        !matches!(self, Self::Unknown(_))
    }
}

impl Serialize for CacheKind {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(match self {
            Self::Ephemeral => "ephemeral",
            Self::Unknown(v) => v,
        })
    }
}

impl<'de> Deserialize<'de> for CacheKind {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Ok(match s.as_str() {
            "ephemeral" => Self::Ephemeral,
            _ => Self::Unknown(s),
        })
    }
}

/// `"5m"` and `"1h"` are known; any other string is held verbatim in `Unknown` and serializes
/// back unchanged (test: src/types/cache.rs::tests::unknown_ttl_round_trips_verbatim).
/// A non-string ttl is a deserialize error (test: src/types/cache.rs::tests::non_string_ttl_is_error).
/// `Unknown` must never be sent (test: src/types/cache.rs::tests::cache_control_unknown_not_sendable).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum CacheTtl {
    FiveMinutes,
    OneHour,
    Unknown(String),
}

impl CacheTtl {
    pub fn is_sendable(&self) -> bool {
        !matches!(self, Self::Unknown(_))
    }
}

impl Serialize for CacheTtl {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(match self {
            Self::FiveMinutes => "5m",
            Self::OneHour => "1h",
            Self::Unknown(v) => v,
        })
    }
}

impl<'de> Deserialize<'de> for CacheTtl {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Ok(match s.as_str() {
            "5m" => Self::FiveMinutes,
            "1h" => Self::OneHour,
            _ => Self::Unknown(s),
        })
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
            serde_json::to_value(&cc).unwrap(),
            json!({"type": "ephemeral"})
        );
        cc.ttl = Some(CacheTtl::FiveMinutes);
        assert_eq!(
            serde_json::to_value(&cc).unwrap(),
            json!({"type": "ephemeral", "ttl": "5m"})
        );
        cc.ttl = Some(CacheTtl::OneHour);
        let v = serde_json::to_value(&cc).unwrap();
        assert_eq!(v, json!({"type": "ephemeral", "ttl": "1h"}));
        assert_eq!(serde_json::from_value::<CacheControl>(v).unwrap(), cc);
    }

    #[test]
    fn cache_ttl_unknown_deserializes() {
        let cc: CacheControl =
            serde_json::from_value(json!({"type":"ephemeral","ttl":"24h"})).unwrap();
        assert_eq!(cc.ttl, Some(CacheTtl::Unknown("24h".into())));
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
        assert_eq!(unknown_kind.kind, CacheKind::Unknown("persistent".into()));
        assert!(!unknown_kind.is_sendable());
    }

    #[test]
    fn unknown_ttl_round_trips_verbatim() {
        let v = json!({"type":"ephemeral","ttl":"24h"});
        let cc: CacheControl = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(cc.ttl, Some(CacheTtl::Unknown("24h".into())));
        assert_eq!(serde_json::to_value(&cc).unwrap(), v);
    }

    #[test]
    fn unknown_kind_round_trips_verbatim() {
        let v = json!({"type":"persistent"});
        let cc: CacheControl = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(cc.kind, CacheKind::Unknown("persistent".into()));
        assert_eq!(serde_json::to_value(&cc).unwrap(), v);
    }

    #[test]
    fn non_string_ttl_is_error() {
        assert!(
            serde_json::from_value::<CacheControl>(json!({"type":"ephemeral","ttl":5})).is_err()
        );
    }
}
