use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use aos_core::Capability;
use aos_kernel::{AttemptJob, RemoteTools, SessionToken, TokenIssuer};
use aos_mcp::token::now_unix;
use aos_mcp::{Gateway, GatewayClient, GatewayKey, McpServers, SessionClaims};

use crate::app::AppError;
use crate::mcp;

pub fn check_listen(listen: &str, allow_remote: bool) -> Result<SocketAddr, AppError> {
    let addr: SocketAddr = listen.trim().parse().map_err(|_| {
        AppError::InvalidArgument(format!("--listen needs IP:PORT, got {listen:?}"))
    })?;
    if !addr.ip().is_loopback() && !allow_remote {
        return Err(AppError::InvalidArgument(format!(
            "--listen {addr} is not a loopback address; the gateway speaks plain HTTP, so put it behind a TLS proxy and pass --allow-remote"
        )));
    }
    Ok(addr)
}

pub fn check_url(url: &str) -> Result<String, AppError> {
    aos_mcp::check_gateway_url(url).map_err(|e| AppError::InvalidArgument(e.to_string()))
}

pub fn key(lookup: impl Fn(&str) -> Option<String>) -> Result<GatewayKey, AppError> {
    GatewayKey::from_lookup(lookup).map_err(|e| AppError::InvalidArgument(e.to_string()))
}

pub fn has_mcp_grants(job_grants: &aos_core::CapabilitySet) -> bool {
    job_grants
        .0
        .iter()
        .any(|c| matches!(c, Capability::Mcp { .. }))
}

pub fn issuer(key: GatewayKey, ttl: Duration) -> TokenIssuer {
    Arc::new(move |job: &AttemptJob| {
        if !has_mcp_grants(&job.granted) {
            return Ok(None);
        }
        let claims = SessionClaims::new(
            job.key.request.clone(),
            job.key.node.clone(),
            job.key.attempt,
            &job.granted,
            now_unix().saturating_add(ttl.as_secs().max(1)),
        );
        key.issue(&claims)
            .map(|t| Some(SessionToken::new(t)))
            .map_err(|e| e.to_string())
    })
}

pub fn remote_tools(url: String) -> RemoteTools {
    Arc::new(move |token: SessionToken| {
        let url = url.clone();
        Box::pin(async move {
            let client = GatewayClient::new(&url, token.as_str()).map_err(|e| e.to_string())?;
            Arc::new(client).tools().await.map_err(|e| e.to_string())
        })
    })
}

pub struct GatewayOpts {
    pub mcp_config: Option<PathBuf>,
    pub listen: String,
    pub allow_remote: bool,
}

fn io(e: std::io::Error) -> AppError {
    AppError::Io {
        path: PathBuf::from("<output>"),
        kind: e.kind(),
    }
}

pub async fn prepare(
    opts: &GatewayOpts,
    lookup: impl Fn(&str) -> Option<String>,
    err: &mut (dyn Write + Send),
) -> Result<(SocketAddr, Gateway), AppError> {
    let addr = check_listen(&opts.listen, opts.allow_remote)?;
    let key = key(lookup)?;
    let Some((path, config)) = mcp::load(opts.mcp_config.as_deref())? else {
        return Err(AppError::InvalidArgument(
            "the gateway needs an MCP config: pass --mcp-config PATH".to_owned(),
        ));
    };
    let servers = McpServers::connect(&config).await;
    writeln!(err, "aos gateway: config {}", path.display()).map_err(io)?;
    for s in servers.servers() {
        if let Some(e) = &s.error {
            writeln!(err, "aos: {e}").map_err(io)?;
        }
    }
    for w in servers.warnings() {
        writeln!(err, "aos: {w}").map_err(io)?;
    }
    Ok((addr, Gateway::new(key, Arc::new(servers))))
}

pub async fn run(
    opts: GatewayOpts,
    out: &mut (dyn Write + Send),
    err: &mut (dyn Write + Send),
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> Result<i32, AppError> {
    let (addr, gateway) = prepare(&opts, |k| std::env::var(k).ok(), err).await?;
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|e| AppError::InvalidArgument(format!("cannot listen on {addr}: {e}")))?;
    let bound = listener.local_addr().map_err(io)?;
    writeln!(
        out,
        "aos gateway: http://{bound}, {} tools from {} servers",
        gateway.servers().tools().len(),
        gateway.servers().servers().len()
    )
    .map_err(io)?;
    out.flush().map_err(io)?;
    aos_mcp::gateway::serve(listener, gateway, shutdown)
        .await
        .map_err(|e| AppError::Io {
            path: Path::new("<gateway>").to_path_buf(),
            kind: e.kind(),
        })?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listen_must_be_loopback_unless_remote_is_allowed() {
        assert_eq!(check_listen("127.0.0.1:7878", false).unwrap().port(), 7878);
        assert!(check_listen("[::1]:0", false).is_ok());
        let err = check_listen("0.0.0.0:7878", false).unwrap_err().to_string();
        assert!(
            err.contains("TLS proxy") && err.contains("--allow-remote"),
            "{err}"
        );
        assert!(check_listen("0.0.0.0:7878", true).is_ok());
        assert!(check_listen("localhost:7878", false).is_err());
    }

    #[tokio::test]
    async fn the_gateway_needs_a_key_and_a_config() {
        let mut err = Vec::new();
        let opts = GatewayOpts {
            mcp_config: None,
            listen: "127.0.0.1:0".into(),
            allow_remote: false,
        };
        let e = prepare(&opts, |_| None, &mut err).await.err().unwrap();
        assert!(e.to_string().contains("AOS_GATEWAY_KEY is not set"), "{e}");
        assert_eq!(e.exit_code(), 2);
        let short = prepare(&opts, |_| Some("short".into()), &mut err)
            .await
            .err()
            .unwrap();
        assert!(short.to_string().contains("at least 32 bytes"), "{short}");
        let dir = tempfile::tempdir().unwrap();
        let missing = GatewayOpts {
            mcp_config: Some(dir.path().join("none.toml")),
            ..opts
        };
        let e = prepare(&missing, |_| Some("k".repeat(40)), &mut err)
            .await
            .err()
            .unwrap();
        assert_eq!(e.exit_code(), 2, "{e}");
    }

    #[test]
    fn issued_tokens_carry_only_mcp_grants_and_skip_jobs_without_them() {
        let k = GatewayKey::new("k".repeat(40)).unwrap();
        let issue = issuer(k.clone(), Duration::from_secs(60));
        let mut job: AttemptJob = serde_json::from_value(serde_json::json!({
            "key": {"request": "req-1", "node": "a", "attempt": 2},
            "session": "req-1-a-2",
            "node": {
                "id": "a", "title": "t", "kind": "code", "goal": "g", "acceptance": [],
                "scope": {"read": [], "write": []}, "deps": [], "complexity": 1,
                "risk": "low", "verify": [], "kb_refs": [], "budget": {
                    "max_cost": null, "max_context_tokens": null, "max_output_tokens": null,
                    "max_attempts": null, "max_wall_secs": null
                }
            },
            "task": "t", "provider": "fake",
            "choice": {"tier": "haiku", "effort": "low", "advisor": null},
            "base": "abc", "workdir": "/w",
            "budget": {"cap": 1, "max_turns": 1, "max_output_tokens": 1}
        }))
        .unwrap();
        assert_eq!(issue(&job).unwrap(), None);
        job.granted =
            crate::solve::granted(&["fake/secret".into()], &["example.com".into()]).unwrap();
        let token = issue(&job).unwrap().unwrap();
        let claims = k.verify(token.as_str(), now_unix()).unwrap();
        assert_eq!(claims.attempt, 2);
        assert_eq!(
            claims.grants,
            vec![Capability::Mcp {
                server: "fake".into(),
                tool: "secret".into()
            }]
        );
        assert!(claims.expires_at_unix <= now_unix() + 60);
        assert!(k.verify(token.as_str(), now_unix() + 61).is_err());
    }
}
