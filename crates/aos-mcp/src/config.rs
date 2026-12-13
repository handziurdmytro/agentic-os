use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

pub const DEFAULT_TIMEOUT_SECS: u64 = 60;
pub const MAX_TIMEOUT_SECS: u64 = 3600;
const FORBIDDEN_ENV: [&str; 2] = ["ANTHROPIC_API_KEY", "JEV_API_KEY"];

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
        cwd: Option<PathBuf>,
    },
    Http {
        url: reqwest::Url,
    },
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
        match (&self.command, &self.url) {
            (Some(command), None) => {
                if command.trim().is_empty() {
                    return Err(bad("command is empty".to_owned()));
                }
                Ok(Endpoint::Stdio {
                    command: command.clone(),
                    args: self.args.clone(),
                    env: self.env.clone(),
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
                Ok(Endpoint::Http { url })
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
