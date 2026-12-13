use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

pub const DEFAULT_TIMEOUT_SECS: u64 = 60;
pub const MAX_TIMEOUT_SECS: u64 = 3600;
const FORBIDDEN_ENV: [&str; 2] = ["ANTHROPIC_API_KEY", "JEV_API_KEY"];
pub const DEFAULT_AUTH_HEADER: &str = "Authorization";
pub const DEFAULT_AUTH_SCHEME: &str = "Bearer";
const RESERVED_HEADERS: [&str; 8] = [
    "accept",
    "connection",
    "content-length",
    "content-type",
    "host",
    "mcp-protocol-version",
    "mcp-session-id",
    "transfer-encoding",
];

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpConfig {
    #[serde(default)]
    pub servers: BTreeMap<String, ServerConfig>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default)]
    pub trust_read_only_hint: bool,
    #[serde(default = "default_timeout")]
    pub timeout_secs: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<AuthConfig>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheme: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_env: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secret_env: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpAuth {
    pub header: reqwest::header::HeaderName,
    pub scheme: String,
    pub token_env: String,
}

fn default_timeout() -> u64 {
    DEFAULT_TIMEOUT_SECS
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Endpoint {
    Stdio {
        command: String,
        args: Vec<String>,
        env: Vec<String>,
        secret_env: Vec<String>,
        cwd: Option<PathBuf>,
    },
    Http {
        url: reqwest::Url,
        auth: Option<HttpAuth>,
    },
}

impl Endpoint {
    pub fn secret_vars(&self) -> Vec<String> {
        match self {
            Endpoint::Stdio { secret_env, .. } => secret_env.clone(),
            Endpoint::Http { auth, .. } => auth.iter().map(|a| a.token_env.clone()).collect(),
        }
    }
}

impl ServerConfig {
    pub fn stdio(command: impl Into<String>, args: Vec<String>) -> Self {
        Self {
            command: Some(command.into()),
            args,
            env: Vec::new(),
            cwd: None,
            url: None,
            trust_read_only_hint: false,
            timeout_secs: DEFAULT_TIMEOUT_SECS,
            auth: None,
        }
    }

    pub fn http(url: impl Into<String>) -> Self {
        Self {
            command: None,
            args: Vec::new(),
            env: Vec::new(),
            cwd: None,
            url: Some(url.into()),
            trust_read_only_hint: false,
            timeout_secs: DEFAULT_TIMEOUT_SECS,
            auth: None,
        }
    }

    pub fn endpoint(&self, name: &str) -> Result<Endpoint> {
        let bad = |why: String| Error::Config(format!("server {name}: {why}"));
        if !valid_server_name(name) {
            return Err(Error::Config(format!(
                "server name {name:?} must match ^[a-zA-Z0-9_-]{{1,32}}$"
            )));
        }
        if !(1..=MAX_TIMEOUT_SECS).contains(&self.timeout_secs) {
            return Err(bad(format!("timeout_secs must be 1..={MAX_TIMEOUT_SECS}")));
        }
        for var in &self.env {
            if !valid_env_name(var) {
                return Err(bad(format!("env entry {var:?} is not a variable name")));
            }
            if FORBIDDEN_ENV.contains(&var.as_str()) {
                return Err(bad(format!(
                    "env entry {var} is a provider key and is never passed to MCP servers"
                )));
            }
        }
        let auth = self.auth.clone().unwrap_or_default();
        match (&self.command, &self.url) {
            (Some(command), None) => {
                if command.trim().is_empty() {
                    return Err(bad("command is empty".to_owned()));
                }
                if auth.header.is_some() || auth.scheme.is_some() || auth.token_env.is_some() {
                    return Err(bad(
                        "auth header, scheme and token_env apply only to a url; use auth.secret_env for a command".to_owned(),
                    ));
                }
                for (i, var) in auth.secret_env.iter().enumerate() {
                    check_secret_name(var, "auth.secret_env").map_err(bad)?;
                    if self.env.contains(var) {
                        return Err(bad(format!(
                            "{var} is listed in both env and auth.secret_env; list a secret only in auth.secret_env"
                        )));
                    }
                    if auth.secret_env[..i].contains(var) {
                        return Err(bad(format!("auth.secret_env lists {var} twice")));
                    }
                }
                Ok(Endpoint::Stdio {
                    command: command.clone(),
                    args: self.args.clone(),
                    env: self.env.clone(),
                    secret_env: auth.secret_env,
                    cwd: self.cwd.clone(),
                })
            }
            (None, Some(url)) => {
                if !self.args.is_empty() || !self.env.is_empty() || self.cwd.is_some() {
                    return Err(bad("args, env and cwd apply only to a command".to_owned()));
                }
                let url = reqwest::Url::parse(url).map_err(|e| bad(format!("url: {e}")))?;
                if !matches!(url.scheme(), "http" | "https") {
                    return Err(bad("url must be http or https".to_owned()));
                }
                let auth = match self.auth.clone() {
                    None => None,
                    Some(a) => Some(http_auth(a).map_err(bad)?),
                };
                Ok(Endpoint::Http { url, auth })
            }
            _ => Err(bad("set exactly one of command or url".to_owned())),
        }
    }
}

pub fn valid_server_name(name: &str) -> bool {
    (1..=32).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn http_auth(auth: AuthConfig) -> std::result::Result<HttpAuth, String> {
    if !auth.secret_env.is_empty() {
        return Err(
            "auth.secret_env applies only to a command; use auth.token_env for a url".to_owned(),
        );
    }
    let Some(token_env) = auth.token_env else {
        return Err("auth needs token_env, the name of the variable holding the token".to_owned());
    };
    check_secret_name(&token_env, "auth.token_env")?;
    let header = auth
        .header
        .unwrap_or_else(|| DEFAULT_AUTH_HEADER.to_owned());
    let header = reqwest::header::HeaderName::from_bytes(header.as_bytes())
        .map_err(|_| format!("auth.header {header:?} is not an HTTP header name"))?;
    if RESERVED_HEADERS.contains(&header.as_str()) {
        return Err(format!("auth.header {header} is set by aos itself"));
    }
    let scheme = auth
        .scheme
        .unwrap_or_else(|| DEFAULT_AUTH_SCHEME.to_owned());
    if !scheme.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(format!(
            "auth.scheme {scheme:?} must be one word of printable ASCII or empty"
        ));
    }
    Ok(HttpAuth {
        header,
        scheme,
        token_env,
    })
}

fn check_secret_name(var: &str, field: &str) -> std::result::Result<(), String> {
    if !valid_secret_name(var) {
        return Err(format!(
            "{field} entry {var:?} must match ^[A-Z_][A-Z0-9_]*$"
        ));
    }
    if FORBIDDEN_ENV.contains(&var) {
        return Err(format!(
            "{field} entry {var} is a provider key and is never passed to MCP servers"
        ));
    }
    Ok(())
}

pub fn valid_secret_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    matches!(bytes.next(), Some(b) if b.is_ascii_uppercase() || b == b'_')
        && bytes.all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

fn valid_env_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    matches!(bytes.next(), Some(b) if b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

impl McpConfig {
    pub fn parse(text: &str) -> Result<McpConfig> {
        let config: McpConfig =
            toml::from_str(text).map_err(|e| Error::Config(e.message().to_owned()))?;
        for (name, server) in &config.servers {
            server.endpoint(name)?;
        }
        Ok(config)
    }

    pub fn load(path: &Path) -> Result<McpConfig> {
        let text = std::fs::read_to_string(path).map_err(|e| Error::ReadConfig {
            path: path.to_path_buf(),
            kind: e.kind(),
        })?;
        McpConfig::parse(&text)
    }
}

pub fn default_path(lookup: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let non_empty = |name: &str| lookup(name).filter(|v| !v.is_empty());
    if let Some(dir) = non_empty("XDG_CONFIG_HOME") {
        return Some(PathBuf::from(dir).join("aos").join("mcp.toml"));
    }
    non_empty("HOME").map(|home| PathBuf::from(home).join(".config/aos/mcp.toml"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_stdio_and_http_servers_with_defaults() {
        let c = McpConfig::parse(
            r#"
[servers.files]
command = "npx"
args = ["-y", "server"]
env = ["PATH", "HOME"]
cwd = "/tmp"
trust_read_only_hint = true

[servers.remote-1]
url = "https://example.test/mcp"
timeout_secs = 5
"#,
        )
        .unwrap();
        let files = &c.servers["files"];
        assert_eq!(files.args, ["-y", "server"]);
        assert_eq!(files.env, ["PATH", "HOME"]);
        assert!(files.trust_read_only_hint);
        assert_eq!(files.timeout_secs, DEFAULT_TIMEOUT_SECS);
        assert!(matches!(
            files.endpoint("files"),
            Ok(Endpoint::Stdio { .. })
        ));
        let remote = &c.servers["remote-1"];
        assert!(!remote.trust_read_only_hint);
        assert_eq!(remote.timeout_secs, 5);
        assert!(matches!(
            remote.endpoint("remote-1"),
            Ok(Endpoint::Http { .. })
        ));
        assert_eq!(McpConfig::parse("").unwrap(), McpConfig::default());
    }

    #[test]
    fn invalid_configs_are_rejected() {
        let bad = [
            "[servers.\"bad name\"]\ncommand = \"x\"",
            "[servers.a]\ncommand = \"x\"\nurl = \"http://h\"",
            "[servers.a]\nargs = [\"x\"]",
            "[servers.a]\nurl = \"ftp://h\"",
            "[servers.a]\nurl = \"http://h\"\nenv = [\"PATH\"]",
            "[servers.a]\ncommand = \"x\"\nenv = [\"1BAD\"]",
            "[servers.a]\ncommand = \"x\"\nenv = [\"ANTHROPIC_API_KEY\"]",
            "[servers.a]\ncommand = \"x\"\ntimeout_secs = 0",
            "[servers.a]\ncommand = \" \"",
            "[servers.a]\ncommand = \"x\"\nunknown = 1",
            "[other]\nx = 1",
            &format!("[servers.{}]\ncommand = \"x\"", "a".repeat(33)),
        ];
        for text in bad {
            assert!(
                matches!(McpConfig::parse(text), Err(Error::Config(_))),
                "{text}"
            );
        }
    }

    #[test]
    fn auth_parses_with_defaults_for_both_kinds() {
        let c = McpConfig::parse(
            r#"
[servers.gh]
command = "gh-mcp"
env = ["PATH"]
[servers.gh.auth]
secret_env = ["GITHUB_TOKEN", "_X1"]

[servers.remote]
url = "https://example.test/mcp"
[servers.remote.auth]
token_env = "REMOTE_TOKEN"

[servers.raw]
url = "https://example.test/mcp"
[servers.raw.auth]
header = "X-Api-Key"
scheme = ""
token_env = "RAW_KEY"
"#,
        )
        .unwrap();
        let gh = c.servers["gh"].endpoint("gh").unwrap();
        assert_eq!(gh.secret_vars(), ["GITHUB_TOKEN", "_X1"]);
        let Endpoint::Http {
            auth: Some(remote), ..
        } = c.servers["remote"].endpoint("remote").unwrap()
        else {
            panic!("expected http auth");
        };
        assert_eq!(remote.header.as_str(), "authorization");
        assert_eq!(remote.scheme, "Bearer");
        assert_eq!(remote.token_env, "REMOTE_TOKEN");
        let Endpoint::Http {
            auth: Some(raw), ..
        } = c.servers["raw"].endpoint("raw").unwrap()
        else {
            panic!("expected http auth");
        };
        assert_eq!(
            (raw.header.as_str(), raw.scheme.as_str()),
            ("x-api-key", "")
        );
        let plain = ServerConfig::http("http://h").endpoint("p").unwrap();
        assert!(plain.secret_vars().is_empty());
    }

    #[test]
    fn invalid_auth_is_rejected_with_the_reason() {
        let cases = [
            (
                "command = \"x\"\n[servers.a.auth]\nsecret_env = [\"lower_case\"]",
                "must match",
            ),
            (
                "command = \"x\"\n[servers.a.auth]\nsecret_env = [\"1BAD\"]",
                "must match",
            ),
            (
                "command = \"x\"\n[servers.a.auth]\nsecret_env = [\"ANTHROPIC_API_KEY\"]",
                "provider key",
            ),
            (
                "command = \"x\"\n[servers.a.auth]\nsecret_env = [\"JEV_API_KEY\"]",
                "provider key",
            ),
            (
                "command = \"x\"\nenv = [\"TOKEN_A\"]\n[servers.a.auth]\nsecret_env = [\"TOKEN_A\"]",
                "both env and",
            ),
            (
                "command = \"x\"\n[servers.a.auth]\nsecret_env = [\"T_A\", \"T_A\"]",
                "twice",
            ),
            (
                "command = \"x\"\n[servers.a.auth]\ntoken_env = \"T_A\"",
                "apply only to a url",
            ),
            (
                "url = \"http://h\"\n[servers.a.auth]\nsecret_env = [\"T_A\"]",
                "only to a command",
            ),
            (
                "url = \"http://h\"\n[servers.a.auth]\nheader = \"X-Key\"",
                "needs token_env",
            ),
            (
                "url = \"http://h\"\n[servers.a.auth]\ntoken_env = \"bad-name\"",
                "must match",
            ),
            (
                "url = \"http://h\"\n[servers.a.auth]\ntoken_env = \"JEV_API_KEY\"",
                "provider key",
            ),
            (
                "url = \"http://h\"\n[servers.a.auth]\ntoken_env = \"T_A\"\nheader = \"bad header\"",
                "not an HTTP header",
            ),
            (
                "url = \"http://h\"\n[servers.a.auth]\ntoken_env = \"T_A\"\nheader = \"Content-Type\"",
                "set by aos",
            ),
            (
                "url = \"http://h\"\n[servers.a.auth]\ntoken_env = \"T_A\"\nscheme = \"Two words\"",
                "one word",
            ),
            (
                "url = \"http://h\"\n[servers.a.auth]\ntoken_env = \"T_A\"\ntoken = \"inline\"",
                "unknown field",
            ),
        ];
        for (body, why) in cases {
            let text = format!("[servers.a]\n{body}");
            match McpConfig::parse(&text) {
                Err(Error::Config(msg)) => assert!(msg.contains(why), "{text}: {msg}"),
                other => panic!("{text}: {other:?}"),
            }
        }
    }

    #[test]
    fn load_reports_a_missing_file() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("mcp.toml");
        assert!(matches!(
            McpConfig::load(&missing),
            Err(Error::ReadConfig {
                kind: std::io::ErrorKind::NotFound,
                ..
            })
        ));
        std::fs::write(&missing, "[servers.a]\ncommand = \"x\"\n").unwrap();
        assert_eq!(McpConfig::load(&missing).unwrap().servers.len(), 1);
    }

    #[test]
    fn default_path_prefers_xdg_config_home() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| (*v).to_owned())
            }
        };
        assert_eq!(
            default_path(env(&[("XDG_CONFIG_HOME", "/x"), ("HOME", "/h")])),
            Some(PathBuf::from("/x/aos/mcp.toml"))
        );
        assert_eq!(
            default_path(env(&[("XDG_CONFIG_HOME", ""), ("HOME", "/h")])),
            Some(PathBuf::from("/h/.config/aos/mcp.toml"))
        );
        assert_eq!(default_path(env(&[])), None);
    }
}
