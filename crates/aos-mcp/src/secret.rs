use aos_core::BoxFuture;
use serde_json::Value;

use crate::{Error, Result};

pub const MIN_SECRET_BYTES: usize = 8;

pub trait CredentialProxy: Send + Sync {
    fn resolve<'a>(&'a self, server: &'a str, vars: &'a [String])
    -> BoxFuture<'a, Result<Secrets>>;
}

type Lookup = Box<dyn Fn(&str) -> Option<String> + Send + Sync>;

pub struct EnvCredentialProxy {
    lookup: Lookup,
}

impl Default for EnvCredentialProxy {
    fn default() -> Self {
        EnvCredentialProxy::from_lookup(|name| std::env::var(name).ok())
    }
}

impl std::fmt::Debug for EnvCredentialProxy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("EnvCredentialProxy")
    }
}

impl EnvCredentialProxy {
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String> + Send + Sync + 'static) -> Self {
        EnvCredentialProxy {
            lookup: Box::new(lookup),
        }
    }
}

impl CredentialProxy for EnvCredentialProxy {
    fn resolve<'a>(
        &'a self,
        server: &'a str,
        vars: &'a [String],
    ) -> BoxFuture<'a, Result<Secrets>> {
        Box::pin(async move {
            let mut values = Vec::with_capacity(vars.len());
            for var in vars {
                let value = (self.lookup)(var).ok_or_else(|| Error::Secret {
                    server: server.to_owned(),
                    var: var.clone(),
                    reason: "is not set in the environment of aos".to_owned(),
                })?;
                values.push((var.clone(), value));
            }
            Secrets::new(server, values)
        })
    }
}

pub struct SecretValue(String);

impl SecretValue {
    pub(crate) fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for SecretValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[redacted]")
    }
}

impl std::fmt::Display for SecretValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[redacted]")
    }
}

#[derive(Default)]
pub struct Secrets {
    values: Vec<(String, SecretValue)>,
    patterns: Vec<(String, String)>,
}

impl std::fmt::Debug for Secrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_map()
            .entries(self.values.iter().map(|(k, v)| (k, v)))
            .finish()
    }
}

impl Secrets {
    pub fn none() -> Secrets {
        Secrets::default()
    }

    pub fn new(server: &str, values: Vec<(String, String)>) -> Result<Secrets> {
        let mut out = Secrets::default();
        for (var, value) in values {
            if value.len() < MIN_SECRET_BYTES {
                return Err(Error::Secret {
                    server: server.to_owned(),
                    var,
                    reason: format!(
                        "is shorter than {MIN_SECRET_BYTES} bytes; refused because redacting it would over-redact"
                    ),
                });
            }
            let marker = format!("[redacted:{var}]");
            for pattern in encodings(&value) {
                if !out.patterns.iter().any(|(p, _)| *p == pattern) {
                    out.patterns.push((pattern, marker.clone()));
                }
            }
            out.values.push((var, SecretValue(value)));
        }
        out.patterns.sort_by_key(|a| std::cmp::Reverse(a.0.len()));
        Ok(out)
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub fn vars(&self) -> impl Iterator<Item = &str> {
        self.values.iter().map(|(k, _)| k.as_str())
    }

    pub fn get(&self, var: &str) -> Option<&SecretValue> {
        self.values.iter().find(|(k, _)| k == var).map(|(_, v)| v)
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&str, &SecretValue)> {
        self.values.iter().map(|(k, v)| (k.as_str(), v))
    }

    pub fn redact(&self, text: &str) -> String {
        let mut out = text.to_owned();
        for (pattern, marker) in &self.patterns {
            if out.contains(pattern.as_str()) {
                out = out.replace(pattern.as_str(), marker);
            }
        }
        out
    }

    pub fn redact_value(&self, value: &Value) -> Value {
        if self.patterns.is_empty() {
            return value.clone();
        }
        match value {
            Value::String(s) => Value::String(self.redact(s)),
            Value::Array(items) => {
                Value::Array(items.iter().map(|v| self.redact_value(v)).collect())
            }
            Value::Object(map) => Value::Object(
                map.iter()
                    .map(|(k, v)| (self.redact(k), self.redact_value(v)))
                    .collect(),
            ),
            other => other.clone(),
        }
    }
}

const STANDARD: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const URL_SAFE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn base64(bytes: &[u8], alphabet: &[u8; 64], pad: bool) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        let chars = chunk.len() + 1;
        for i in 0..4 {
            if i < chars {
                out.push(char::from(alphabet[((n >> (18 - 6 * i)) & 63) as usize]));
            } else if pad {
                out.push('=');
            }
        }
    }
    out
}

fn embedded_base64(value: &[u8], alphabet: &[u8; 64]) -> Vec<String> {
    let mut out = Vec::new();
    for (offset, skip) in [(0usize, 0usize), (1, 2), (2, 3)] {
        let mut input = vec![0u8; offset];
        input.extend_from_slice(value);
        let encoded = base64(&input, alphabet, false);
        let tail = usize::from(input.len() % 3 != 0);
        if encoded.len() > skip + tail {
            out.push(encoded[skip..encoded.len() - tail].to_owned());
        }
    }
    out
}

fn percent(value: &str, upper: bool, form: bool) -> String {
    let mut out = String::with_capacity(value.len() * 3);
    for b in value.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(char::from(b))
            }
            b' ' if form => out.push('+'),
            _ if upper => out.push_str(&format!("%{b:02X}")),
            _ => out.push_str(&format!("%{b:02x}")),
        }
    }
    out
}

fn encodings(value: &str) -> Vec<String> {
    let bytes = value.as_bytes();
    let mut out = vec![value.to_owned()];
    if let Ok(json) = serde_json::to_string(value) {
        out.push(json[1..json.len() - 1].to_owned());
    }
    for (upper, form) in [(true, false), (false, false), (true, true), (false, true)] {
        out.push(percent(value, upper, form));
    }
    for alphabet in [STANDARD, URL_SAFE] {
        out.push(base64(bytes, alphabet, true));
        out.extend(embedded_base64(bytes, alphabet));
    }
    out.retain(|p| !p.is_empty());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "tok-test-123/abc+def=x y";

    fn secrets() -> Secrets {
        Secrets::new("s", vec![("MCP_TOKEN".to_owned(), TOKEN.to_owned())]).unwrap()
    }

    #[test]
    fn base64_matches_known_vectors() {
        assert_eq!(base64(b"", STANDARD, true), "");
        assert_eq!(base64(b"f", STANDARD, true), "Zg==");
        assert_eq!(base64(b"fo", STANDARD, true), "Zm8=");
        assert_eq!(base64(b"foo", STANDARD, true), "Zm9v");
        assert_eq!(base64(b"foob", STANDARD, false), "Zm9vYg");
        assert_eq!(base64(&[0xfb, 0xff], URL_SAFE, true), "-_8=");
        assert_eq!(base64(&[0xfb, 0xff], STANDARD, true), "+/8=");
    }

    #[test]
    fn redacts_raw_json_url_and_base64_forms() {
        let s = secrets();
        let marker = "[redacted:MCP_TOKEN]";
        let raw = format!("x {TOKEN} y");
        assert_eq!(s.redact(&raw), format!("x {marker} y"));
        let pct = percent(TOKEN, true, false);
        assert_eq!(s.redact(&format!("q={pct}")), format!("q={marker}"));
        let lower = percent(TOKEN, false, false);
        assert_eq!(s.redact(&lower), marker);
        let form = percent(TOKEN, true, true);
        assert_eq!(s.redact(&form), marker);
        let b64 = base64(TOKEN.as_bytes(), STANDARD, true);
        assert_eq!(s.redact(&format!("Basic {b64}")), format!("Basic {marker}"));
        let url = base64(TOKEN.as_bytes(), URL_SAFE, true);
        assert_eq!(s.redact(&url), marker);
        for prefix in ["u:", "us:", "use:"] {
            let blob = base64(format!("{prefix}{TOKEN}").as_bytes(), STANDARD, true);
            assert!(
                !s.redact(&blob).contains(&blob[blob.len() / 2..]),
                "{prefix}"
            );
            assert!(s.redact(&blob).contains(marker), "{prefix}");
        }
        assert_eq!(s.redact("nothing here"), "nothing here");
    }

    #[test]
    fn redact_value_walks_keys_and_strings() {
        let s = secrets();
        let v = serde_json::json!({TOKEN: [TOKEN, 1, {"k": format!("a{TOKEN}")}]});
        let out = s.redact_value(&v).to_string();
        assert!(!out.contains(TOKEN), "{out}");
        assert!(out.contains("[redacted:MCP_TOKEN]"), "{out}");
    }

    #[test]
    fn short_secrets_are_refused_and_debug_hides_values() {
        let err = Secrets::new("s", vec![("SHORT".to_owned(), "1234567".to_owned())]).unwrap_err();
        let text = format!("{err} {err:?}");
        assert!(
            text.contains("SHORT") && text.contains("shorter than 8"),
            "{text}"
        );
        assert!(!text.contains("1234567"), "{text}");
        let s = secrets();
        let debug = format!(
            "{s:?} {:?} {}",
            s.get("MCP_TOKEN").unwrap(),
            s.get("MCP_TOKEN").unwrap()
        );
        assert!(!debug.contains(TOKEN), "{debug}");
        assert!(
            debug.contains("MCP_TOKEN") && debug.contains("[redacted]"),
            "{debug}"
        );
    }

    #[tokio::test]
    async fn env_proxy_names_a_missing_variable_without_values() {
        let proxy = EnvCredentialProxy::from_lookup(|k| (k == "SET_ONE").then(|| TOKEN.to_owned()));
        let vars = vec!["SET_ONE".to_owned(), "MISSING_ONE".to_owned()];
        let err = proxy.resolve("srv", &vars).await.unwrap_err();
        let text = err.to_string();
        assert!(
            text.contains("MISSING_ONE") && text.contains("srv"),
            "{text}"
        );
        assert!(!text.contains(TOKEN), "{text}");
        let ok = proxy.resolve("srv", &vars[..1]).await.unwrap();
        assert_eq!(ok.vars().collect::<Vec<_>>(), ["SET_ONE"]);
        assert_eq!(ok.get("SET_ONE").unwrap().expose(), TOKEN);
    }
}
