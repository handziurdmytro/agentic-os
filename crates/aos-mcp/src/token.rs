use aos_core::{Capability, CapabilitySet, NodeId, RequestId};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

use crate::{Error, Result};

pub const GATEWAY_KEY_ENV: &str = "AOS_GATEWAY_KEY";

pub const MIN_KEY_BYTES: usize = 32;

pub const MAX_TOKEN_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionClaims {
    pub request: RequestId,
    pub node: NodeId,
    pub attempt: u32,
    pub grants: Vec<Capability>,
    pub expires_at_unix: u64,
}

impl SessionClaims {
    pub fn new(
        request: RequestId,
        node: NodeId,
        attempt: u32,
        granted: &CapabilitySet,
        expires_at_unix: u64,
    ) -> SessionClaims {
        let mut grants: Vec<(String, String)> = granted
            .0
            .iter()
            .filter_map(|c| match c {
                Capability::Mcp { server, tool } => Some((server.clone(), tool.clone())),
                _ => None,
            })
            .collect();
        grants.sort();
        grants.dedup();
        SessionClaims {
            request,
            node,
            attempt,
            grants: grants
                .into_iter()
                .map(|(server, tool)| Capability::Mcp { server, tool })
                .collect(),
            expires_at_unix,
        }
    }

    pub fn caps(&self) -> CapabilitySet {
        CapabilitySet(
            self.grants
                .iter()
                .filter(|c| matches!(c, Capability::Mcp { .. }))
                .cloned()
                .collect(),
        )
    }

    pub fn allows_mcp(&self, server: &str, tool: &str) -> bool {
        self.caps().allows_mcp(server, tool)
    }
}

#[derive(Clone)]
pub struct GatewayKey(Vec<u8>);

impl std::fmt::Debug for GatewayKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GatewayKey([redacted])")
    }
}

impl GatewayKey {
    pub fn new(bytes: impl Into<Vec<u8>>) -> Result<GatewayKey> {
        let bytes = bytes.into();
        if bytes.len() < MIN_KEY_BYTES {
            return Err(Error::GatewayKey(format!(
                "{GATEWAY_KEY_ENV} must be at least {MIN_KEY_BYTES} bytes, got {}",
                bytes.len()
            )));
        }
        Ok(GatewayKey(bytes))
    }

    pub fn from_env() -> Result<GatewayKey> {
        GatewayKey::from_lookup(|k| std::env::var(k).ok())
    }

    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<GatewayKey> {
        match lookup(GATEWAY_KEY_ENV) {
            Some(v) if !v.is_empty() => GatewayKey::new(v.into_bytes()),
            _ => Err(Error::GatewayKey(format!("{GATEWAY_KEY_ENV} is not set"))),
        }
    }

    fn mac(&self) -> Result<Hmac<Sha256>> {
        <Hmac<Sha256> as KeyInit>::new_from_slice(&self.0)
            .map_err(|_| Error::GatewayKey("the key cannot be used for HMAC".to_owned()))
    }

    pub fn issue(&self, claims: &SessionClaims) -> Result<String> {
        let payload = canonical(claims)?;
        let mut mac = self.mac()?;
        mac.update(&payload);
        let tag = mac.finalize().into_bytes();
        Ok(format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(&payload),
            URL_SAFE_NO_PAD.encode(tag)
        ))
    }

    pub fn verify(&self, token: &str, now_unix: u64) -> Result<SessionClaims> {
        let bad = |why: &str| Error::Token(why.to_owned());
        if token.len() > MAX_TOKEN_BYTES {
            return Err(bad("too long"));
        }
        let mut parts = token.split('.');
        let (Some(payload), Some(tag), None) = (parts.next(), parts.next(), parts.next()) else {
            return Err(bad("malformed"));
        };
        let payload = URL_SAFE_NO_PAD
            .decode(payload)
            .map_err(|_| bad("malformed"))?;
        let tag = URL_SAFE_NO_PAD.decode(tag).map_err(|_| bad("malformed"))?;
        let mut mac = self.mac()?;
        mac.update(&payload);
        mac.verify_slice(&tag).map_err(|_| bad("bad signature"))?;
        let claims: SessionClaims =
            serde_json::from_slice(&payload).map_err(|_| bad("malformed claims"))?;
        if now_unix >= claims.expires_at_unix {
            return Err(Error::Token("expired".to_owned()));
        }
        Ok(claims)
    }
}

pub fn canonical(claims: &SessionClaims) -> Result<Vec<u8>> {
    serde_json::to_vec(claims).map_err(|e| Error::Token(format!("cannot encode claims: {e}")))
}

pub fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "0123456789abcdef0123456789abcdef-fake";

    fn key() -> GatewayKey {
        GatewayKey::new(KEY).unwrap()
    }

    fn claims(expires: u64) -> SessionClaims {
        SessionClaims::new(
            RequestId::new("req-1").unwrap(),
            NodeId::new("a").unwrap(),
            2,
            &CapabilitySet(vec![
                Capability::Mcp {
                    server: "gh".into(),
                    tool: "search".into(),
                },
                Capability::Write { glob: "**".into() },
                Capability::Mcp {
                    server: "fake".into(),
                    tool: "*".into(),
                },
                Capability::Mcp {
                    server: "gh".into(),
                    tool: "search".into(),
                },
            ]),
            expires,
        )
    }

    #[test]
    fn tokens_round_trip_and_keep_only_sorted_mcp_grants() {
        let c = claims(2_000);
        let token = key().issue(&c).unwrap();
        let back = key().verify(&token, 1_999).unwrap();
        assert_eq!(back, c);
        assert_eq!(back.grants.len(), 2);
        assert!(back.allows_mcp("fake", "anything"));
        assert!(back.allows_mcp("gh", "search"));
        assert!(!back.allows_mcp("gh", "delete"));
        assert!(!token.contains(KEY));
    }

    #[test]
    fn canonical_encoding_is_stable() {
        let bytes = canonical(&claims(1_700_000_000)).unwrap();
        assert_eq!(
            String::from_utf8(bytes).unwrap(),
            concat!(
                r#"{"request":"req-1","node":"a","attempt":2,"grants":["#,
                r#"{"kind":"mcp","server":"fake","tool":"*"},"#,
                r#"{"kind":"mcp","server":"gh","tool":"search"}],"#,
                r#""expires_at_unix":1700000000}"#
            )
        );
        let a = key().issue(&claims(5)).unwrap();
        let b = key().issue(&claims(5)).unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn tampered_payload_or_mac_and_other_keys_are_refused() {
        let token = key().issue(&claims(2_000)).unwrap();
        let (payload, tag) = token.split_once('.').unwrap();
        let mut forged = claims(2_000);
        forged.grants.push(Capability::Mcp {
            server: "prod".into(),
            tool: "*".into(),
        });
        let forged_payload = URL_SAFE_NO_PAD.encode(canonical(&forged).unwrap());
        let err = key()
            .verify(&format!("{forged_payload}.{tag}"), 1)
            .unwrap_err();
        assert!(err.to_string().contains("bad signature"), "{err}");
        let mut flipped = URL_SAFE_NO_PAD.decode(tag).unwrap();
        flipped[0] ^= 1;
        let err = key()
            .verify(&format!("{payload}.{}", URL_SAFE_NO_PAD.encode(flipped)), 1)
            .unwrap_err();
        assert!(err.to_string().contains("bad signature"), "{err}");
        let other = GatewayKey::new("another-key-that-is-long-enough-000").unwrap();
        assert!(other.verify(&token, 1).is_err());
        for bad in ["", "x", "a.b.c", "!!.!!", &format!("{payload}.")] {
            assert!(key().verify(bad, 1).is_err(), "{bad}");
        }
        let long = "a".repeat(MAX_TOKEN_BYTES + 1);
        assert!(key().verify(&long, 1).is_err());
    }

    #[test]
    fn expired_tokens_are_refused_at_the_expiry_second() {
        let token = key().issue(&claims(100)).unwrap();
        assert!(key().verify(&token, 99).is_ok());
        let err = key().verify(&token, 100).unwrap_err().to_string();
        assert!(err.contains("expired"), "{err}");
    }

    #[test]
    fn short_or_missing_keys_are_refused_and_debug_hides_the_key() {
        let err = GatewayKey::new("short").unwrap_err().to_string();
        assert!(err.contains("at least 32 bytes"), "{err}");
        assert!(!err.contains("short"), "{err}");
        let err = GatewayKey::from_lookup(|_| None).unwrap_err().to_string();
        assert!(err.contains("AOS_GATEWAY_KEY is not set"), "{err}");
        let ok = GatewayKey::from_lookup(|k| (k == GATEWAY_KEY_ENV).then(|| KEY.to_owned()));
        assert!(ok.is_ok());
        assert!(!format!("{:?}", key()).contains(KEY));
    }

    #[test]
    fn hmac_matches_rfc_4231_case_2() {
        let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(b"Jefe").unwrap();
        mac.update(b"what do ya want for nothing?");
        let hex: String = mac
            .finalize()
            .into_bytes()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(
            hex,
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }
}
