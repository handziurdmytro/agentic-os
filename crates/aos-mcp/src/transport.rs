use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard};

use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::oneshot;

use crate::secret::Secrets;
use crate::sse::SseParser;

pub(crate) const MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;
const EXITED: &str = "the MCP server exited";
const MAX_ERROR_BODY_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RpcError {
    Closed(String),
    Timeout,
    Rpc { code: i64, message: String },
    Protocol(String),
    Transport(String),
}

pub(crate) enum Conn {
    Stdio(StdioConn),
    Http(HttpConn),
}

impl Conn {
    pub(crate) async fn round_trip(&self, id: u64, msg: Value) -> Result<Value, RpcError> {
        match self {
            Conn::Stdio(c) => c.round_trip(id, msg).await,
            Conn::Http(c) => c
                .post(&msg, Some(id))
                .await?
                .ok_or_else(|| RpcError::Protocol("no response".to_owned())),
        }
    }

    pub(crate) async fn notify(&self, msg: Value) -> Result<(), RpcError> {
        match self {
            Conn::Stdio(c) => write_line(&c.stdin, &msg).await.map_err(RpcError::Closed),
            Conn::Http(c) => c.post(&msg, None).await.map(|_| ()),
        }
    }

    pub(crate) fn forget(&self, id: u64) {
        if let Conn::Stdio(c) = self {
            lock(&c.state).waiting.remove(&id);
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Default)]
struct Pending {
    waiting: HashMap<u64, oneshot::Sender<Value>>,
    closed: Option<String>,
}

pub(crate) struct StdioConn {
    stdin: Arc<tokio::sync::Mutex<ChildStdin>>,
    state: Arc<Mutex<Pending>>,
    _child: Child,
}

impl StdioConn {
    pub(crate) fn spawn(
        command: &str,
        args: &[String],
        env: &[String],
        secrets: &Secrets,
        cwd: Option<&PathBuf>,
    ) -> std::io::Result<StdioConn> {
        let mut cmd = Command::new(command);
        cmd.args(args)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        for var in env {
            if let Some(value) = std::env::var_os(var) {
                cmd.env(var, value);
            }
        }
        for (var, value) in secrets.iter() {
            cmd.env(var, value.expose());
        }
        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }
        let mut child = cmd.spawn()?;
        let missing = || std::io::Error::from(std::io::ErrorKind::BrokenPipe);
        let stdin = child.stdin.take().ok_or_else(missing)?;
        let stdout = child.stdout.take().ok_or_else(missing)?;
        let state = Arc::new(Mutex::new(Pending::default()));
        let stdin = Arc::new(tokio::sync::Mutex::new(stdin));
        tokio::spawn(read_loop(
            BufReader::new(stdout),
            state.clone(),
            stdin.clone(),
        ));
        Ok(StdioConn {
            stdin,
            state,
            _child: child,
        })
    }

    async fn round_trip(&self, id: u64, msg: Value) -> Result<Value, RpcError> {
        let rx = {
            let mut st = lock(&self.state);
            if let Some(reason) = &st.closed {
                return Err(RpcError::Closed(reason.clone()));
            }
            let (tx, rx) = oneshot::channel();
            st.waiting.insert(id, tx);
            rx
        };
        if let Err(reason) = write_line(&self.stdin, &msg).await {
            lock(&self.state).waiting.remove(&id);
            return Err(RpcError::Closed(reason));
        }
        rx.await.map_err(|_| {
            RpcError::Closed(
                lock(&self.state)
                    .closed
                    .clone()
                    .unwrap_or_else(|| EXITED.to_owned()),
            )
        })
    }
}

async fn write_line(stdin: &tokio::sync::Mutex<ChildStdin>, msg: &Value) -> Result<(), String> {
    let mut bytes = serde_json::to_vec(msg).map_err(|e| e.to_string())?;
    bytes.push(b'\n');
    let mut w = stdin.lock().await;
    w.write_all(&bytes)
        .await
        .map_err(|e| format!("{EXITED} (write failed: {})", e.kind()))?;
    w.flush()
        .await
        .map_err(|e| format!("{EXITED} (write failed: {})", e.kind()))
}

async fn read_loop(
    mut reader: BufReader<ChildStdout>,
    state: Arc<Mutex<Pending>>,
    stdin: Arc<tokio::sync::Mutex<ChildStdin>>,
) {
    let reason = loop {
        let mut line = Vec::new();
        let limit = (MAX_MESSAGE_BYTES + 1) as u64;
        match (&mut reader).take(limit).read_until(b'\n', &mut line).await {
            Ok(0) => break EXITED.to_owned(),
            Ok(_) if line.len() > MAX_MESSAGE_BYTES => {
                break "the MCP server sent a message over 16 MiB".to_owned();
            }
            Ok(_) => {}
            Err(e) => break format!("reading from the MCP server failed: {}", e.kind()),
        }
        let Ok(msg) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        if let Some(method) = msg.get("method").and_then(Value::as_str) {
            if let Some(id) = msg.get("id") {
                let reply = if method == "ping" {
                    json!({"jsonrpc": "2.0", "id": id, "result": {}})
                } else {
                    json!({"jsonrpc": "2.0", "id": id, "error": {
                        "code": -32601, "message": "method not supported by the aos client"
                    }})
                };
                let _ = write_line(&stdin, &reply).await;
            }
            continue;
        }
        if let Some(id) = msg.get("id").and_then(Value::as_u64)
            && let Some(tx) = lock(&state).waiting.remove(&id)
        {
            let _ = tx.send(msg);
        }
    };
    let mut st = lock(&state);
    st.closed = Some(reason);
    st.waiting.clear();
}

pub(crate) struct HttpConn {
    client: reqwest::Client,
    url: reqwest::Url,
    session: Mutex<Option<String>>,
    protocol: Mutex<Option<String>>,
    auth: Option<(reqwest::header::HeaderName, reqwest::header::HeaderValue)>,
}

impl HttpConn {
    pub(crate) fn new(
        url: reqwest::Url,
        auth: Option<(reqwest::header::HeaderName, reqwest::header::HeaderValue)>,
    ) -> Result<HttpConn, String> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| format!("cannot build the HTTP client: {}", e.without_url()))?;
        Ok(HttpConn {
            client,
            url,
            session: Mutex::new(None),
            protocol: Mutex::new(None),
            auth,
        })
    }

    pub(crate) fn set_protocol(&self, version: String) {
        *lock(&self.protocol) = Some(version);
    }

    async fn post(&self, msg: &Value, id: Option<u64>) -> Result<Option<Value>, RpcError> {
        let body = serde_json::to_vec(msg).map_err(|e| RpcError::Protocol(e.to_string()))?;
        let mut req = self
            .client
            .post(self.url.clone())
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .header(
                reqwest::header::ACCEPT,
                "application/json, text/event-stream",
            )
            .body(body);
        if let Some(session) = lock(&self.session).clone() {
            req = req.header("mcp-session-id", session);
        }
        if let Some(version) = lock(&self.protocol).clone() {
            req = req.header("mcp-protocol-version", version);
        }
        if let Some((name, value)) = &self.auth {
            req = req.header(name.clone(), value.clone());
        }
        let resp = req
            .send()
            .await
            .map_err(|e| RpcError::Transport(e.without_url().to_string()))?;
        if let Some(session) = resp
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
        {
            *lock(&self.session) = Some(session.to_owned());
        }
        let status = resp.status();
        if !status.is_success() {
            return Err(RpcError::Transport(error_text(status, resp).await));
        }
        let Some(id) = id else {
            return Ok(None);
        };
        let sse = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.trim_start().starts_with("text/event-stream"));
        let read_err = |e: reqwest::Error| RpcError::Transport(e.without_url().to_string());
        let mut stream = resp.bytes_stream();
        if sse {
            let mut parser = SseParser::default();
            while let Some(chunk) = stream.next().await {
                for data in parser.feed(&chunk.map_err(read_err)?) {
                    if let Some(found) = serde_json::from_str::<Value>(&data)
                        .ok()
                        .and_then(|v| response_for(v, id))
                    {
                        return Ok(Some(found));
                    }
                }
                if parser.pending_bytes() > MAX_MESSAGE_BYTES {
                    return Err(RpcError::Protocol("an SSE event is over 16 MiB".to_owned()));
                }
            }
            return Err(RpcError::Closed(
                "the MCP server ended the stream without a response".to_owned(),
            ));
        }
        let mut body = Vec::new();
        while let Some(chunk) = stream.next().await {
            body.extend_from_slice(&chunk.map_err(read_err)?);
            if body.len() > MAX_MESSAGE_BYTES {
                return Err(RpcError::Protocol("the response is over 16 MiB".to_owned()));
            }
        }
        let value: Value = serde_json::from_slice(&body)
            .map_err(|_| RpcError::Protocol("the response is not JSON".to_owned()))?;
        response_for(value, id)
            .map(Some)
            .ok_or_else(|| RpcError::Protocol("no response carries the request id".to_owned()))
    }
}

async fn error_text(status: reqwest::StatusCode, resp: reqwest::Response) -> String {
    let mut body = Vec::new();
    let mut stream = resp.bytes_stream();
    while let Some(Ok(chunk)) = stream.next().await {
        body.extend_from_slice(&chunk);
        if body.len() >= MAX_ERROR_BODY_BYTES {
            break;
        }
    }
    let text = String::from_utf8_lossy(&body);
    let text = text.trim();
    if text.is_empty() {
        format!("HTTP {}", status.as_u16())
    } else {
        format!("HTTP {}: {text}", status.as_u16())
    }
}

fn response_for(value: Value, id: u64) -> Option<Value> {
    match value {
        Value::Array(items) => items.into_iter().find_map(|v| response_for(v, id)),
        v if v.get("method").is_none() && v.get("id").and_then(Value::as_u64) == Some(id) => {
            Some(v)
        }
        _ => None,
    }
}
