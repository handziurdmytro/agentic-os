use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aos_core::CapabilitySet;
use aos_mcp::{McpConfig, McpServers};
use aos_tools::{Risk, Tool};

use crate::app::AppError;

#[derive(Clone, Default)]
pub struct McpHandle(pub Option<Arc<McpServers>>);

impl std::fmt::Debug for McpHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.0 {
            Some(s) => s.fmt(f),
            None => f.write_str("no MCP"),
        }
    }
}

impl PartialEq for McpHandle {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

impl Eq for McpHandle {}

impl McpHandle {
    pub fn new(servers: McpServers) -> Self {
        McpHandle(Some(Arc::new(servers)))
    }

    pub fn tools_for(&self, caps: Option<&CapabilitySet>) -> Vec<Arc<dyn Tool>> {
        self.0
            .as_ref()
            .map(|s| s.tools_for(caps))
            .unwrap_or_default()
    }
}

pub fn config_path(
    explicit: Option<&Path>,
    lookup: impl Fn(&str) -> Option<String>,
) -> Option<PathBuf> {
    match explicit {
        Some(p) => Some(p.to_path_buf()),
        None => aos_mcp::config::default_path(lookup).filter(|p| p.is_file()),
    }
}

pub(crate) fn load(explicit: Option<&Path>) -> Result<Option<(PathBuf, McpConfig)>, AppError> {
    let Some(path) = config_path(explicit, |k| std::env::var(k).ok()) else {
        return Ok(None);
    };
    let config = McpConfig::load(&path)?;
    Ok(Some((path, config)))
}

pub async fn connect(
    explicit: Option<&Path>,
    err: &mut (dyn Write + Send),
) -> Result<McpHandle, AppError> {
    let Some((_, config)) = load(explicit)? else {
        return Ok(McpHandle::default());
    };
    if config.servers.is_empty() {
        return Ok(McpHandle::default());
    }
    let servers = McpServers::connect(&config).await;
    for s in servers.servers() {
        if let Some(e) = &s.error {
            let _ = writeln!(err, "aos: {e}; continuing without its tools");
        }
    }
    for w in servers.warnings() {
        let _ = writeln!(err, "aos: mcp: {w}");
    }
    Ok(McpHandle::new(servers))
}

fn risk_name(risk: Risk) -> &'static str {
    match risk {
        Risk::ReadOnly => "read_only",
        Risk::Reversible => "reversible",
        Risk::Irreversible => "irreversible",
    }
}

pub async fn list(explicit: Option<&Path>, out: &mut (dyn Write + Send)) -> Result<i32, AppError> {
    let say = |out: &mut (dyn Write + Send), line: String| {
        writeln!(out, "{line}").map_err(|e| AppError::Io {
            path: PathBuf::from("<output>"),
            kind: e.kind(),
        })
    };
    let Some((path, config)) = load(explicit)? else {
        let looked = aos_mcp::config::default_path(|k| std::env::var(k).ok())
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "~/.config/aos/mcp.toml".to_owned());
        say(out, format!("no MCP config ({looked} does not exist)"))?;
        return Ok(0);
    };
    say(out, format!("config: {}", path.display()))?;
    if config.servers.is_empty() {
        say(out, "no servers configured".to_owned())?;
        return Ok(0);
    }
    let servers = McpServers::connect(&config).await;
    for s in servers.servers() {
        if let Some(e) = &s.error {
            say(out, format!("{}: error: {e}", s.name))?;
            continue;
        }
        let tools: Vec<_> = servers
            .tools()
            .iter()
            .filter(|t| t.server() == s.name)
            .collect();
        say(out, format!("{}: ok, {} tools", s.name, tools.len()))?;
        for t in tools {
            say(
                out,
                format!("  {}  {}  {}", t.tool(), risk_name(t.risk()), t.name()),
            )?;
        }
    }
    for w in servers.warnings() {
        say(out, format!("warning: {w}"))?;
    }
    Ok(i32::from(servers.any_failed()))
}
