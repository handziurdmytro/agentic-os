//! In-place local sandbox: runs commands as child processes inside a directory, with a
//! cleared environment, output caps and a hard timeout that kills the whole process group.
//! With `Confinement::Bubblewrap` every command is wrapped by `bwrap::bwrap_argv`.

use crate::bwrap::{CHILD_PATH, bwrap_argv, probe};
use crate::{Confinement, Error, ExecOutput, ExecRequest, Result, Sandbox, SandboxId, SandboxSpec};
use aos_core::BoxFuture;
use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

/// Per-stream capture cap in bytes.
const OUTPUT_CAP: usize = 64 * 1024;
/// Time allowed to drain pipes after the process is gone.
const DRAIN_GRACE: Duration = Duration::from_secs(2);
const DEFAULT_BWRAP: &str = "bwrap";

/// Bubblewrap settings fixed at `create` for one sandbox.
#[derive(Debug, Clone)]
struct BwrapProfile {
    program: PathBuf,
    network: bool,
    /// Canonical, absolute, UTF-8; none is `/`, the user's home or an ancestor of it.
    extra_ro: Vec<PathBuf>,
}

/// A live sandbox. Invariant: `root` is canonical; `bwrap` is `Some` iff the spec asked for
/// `Confinement::Bubblewrap` and the probe passed.
#[derive(Debug, Clone)]
struct Entry {
    root: PathBuf,
    bwrap: Option<BwrapProfile>,
}

/// Sandbox that runs commands in place in a registered directory. Invariant: children see only
/// the allowlisted environment (never parent secrets); `destroy` never deletes files; a sandbox
/// created with `Confinement::Bubblewrap` runs every command under bwrap and is never created
/// unconfined (a failed probe is `Error::Unavailable`).
#[derive(Debug)]
pub struct LocalSandbox {
    next: AtomicU64,
    roots: Mutex<HashMap<SandboxId, Entry>>,
    bwrap_program: PathBuf,
}

impl Default for LocalSandbox {
    fn default() -> Self {
        Self {
            next: AtomicU64::new(0),
            roots: Mutex::new(HashMap::new()),
            bwrap_program: PathBuf::from(DEFAULT_BWRAP),
        }
    }
}

impl LocalSandbox {
    /// Sets the bubblewrap program used by later `create` calls (default `bwrap`, resolved via
    /// the child PATH).
    #[must_use]
    pub fn with_bwrap_program(mut self, path: impl Into<PathBuf>) -> Self {
        self.bwrap_program = path.into();
        self
    }

    fn roots(&self) -> MutexGuard<'_, HashMap<SandboxId, Entry>> {
        self.roots.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The user's home as seen by this process, canonical when possible.
fn user_home() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    if home.as_os_str().is_empty() {
        return None;
    }
    Some(std::fs::canonicalize(&home).unwrap_or(home))
}

/// Rejects a bind source that is `/`, non-UTF-8, or the user's home or one of its ancestors.
fn check_bind(path: &Path, home: Option<&Path>, what: &str) -> Result<()> {
    let shown = path.display();
    if path.to_str().is_none() {
        return Err(Error::InvalidRequest(format!(
            "{what} is not UTF-8: {shown}"
        )));
    }
    if path == Path::new("/") || home.is_some_and(|h| h.starts_with(path)) {
        return Err(Error::InvalidRequest(format!(
            "{what} would expose / or the user's home: {shown}"
        )));
    }
    Ok(())
}

/// Validates a bubblewrap request for `root` and returns the extra read-only paths, canonical.
fn bwrap_paths(root: &Path, extra_ro_paths: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let home = user_home();
    check_bind(root, home.as_deref(), "sandbox root")?;
    let mut out = Vec::with_capacity(extra_ro_paths.len());
    for p in extra_ro_paths {
        if !p.is_absolute() {
            return Err(Error::InvalidRequest(format!(
                "extra read-only path is not absolute: {}",
                p.display()
            )));
        }
        let c = std::fs::canonicalize(p).map_err(|e| {
            Error::InvalidRequest(format!("extra read-only path {}: {e}", p.display()))
        })?;
        check_bind(&c, home.as_deref(), "extra read-only path")?;
        out.push(c);
    }
    Ok(out)
}

#[derive(Default)]
struct Capture {
    buf: Vec<u8>,
    dropped: u64,
}

async fn read_capped<R: AsyncRead + Unpin>(mut reader: R, cap: Arc<Mutex<Capture>>) {
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) | Err(_) => return,
            Ok(n) => {
                let mut c = cap.lock().unwrap_or_else(|e| e.into_inner());
                let room = OUTPUT_CAP.saturating_sub(c.buf.len());
                let take = room.min(n);
                c.buf.extend_from_slice(&chunk[..take]);
                c.dropped += (n - take) as u64;
            }
        }
    }
}

fn render(cap: &Mutex<Capture>) -> String {
    let c = cap.lock().unwrap_or_else(|e| e.into_inner());
    let mut s = String::from_utf8_lossy(&c.buf).into_owned();
    if c.dropped > 0 {
        s.push_str(&format!("\n[truncated {} bytes]", c.dropped));
    }
    s
}

/// Lexically resolves `cwd` against `root`; rejects anything that lands outside it.
fn resolve_cwd(root: &Path, cwd: &Path) -> Result<PathBuf> {
    let joined = root.join(cwd);
    let mut out = PathBuf::new();
    for comp in joined.components() {
        match comp {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    if out.starts_with(root) {
        Ok(out)
    } else {
        Err(Error::InvalidRequest(format!(
            "cwd escapes the sandbox root: {}",
            cwd.display()
        )))
    }
}

async fn run(entry: Entry, request: ExecRequest) -> Result<ExecOutput> {
    let root = entry.root;
    if request.argv.is_empty() {
        return Err(Error::InvalidRequest("argv is empty".to_owned()));
    }
    let cwd = resolve_cwd(&root, &request.cwd)?;
    let argv = match &entry.bwrap {
        Some(b) => bwrap_argv(
            &b.program,
            &root,
            &cwd,
            b.network,
            &b.extra_ro,
            &request.argv,
        ),
        None => request.argv,
    };
    let (program, args) = argv
        .split_first()
        .ok_or_else(|| Error::InvalidRequest("argv is empty".to_owned()))?;

    let mut cmd = Command::new(program);
    cmd.args(args)
        .current_dir(&cwd)
        .env_clear()
        .env("PATH", CHILD_PATH)
        .env("HOME", &root)
        .env("LANG", "C.UTF-8")
        .env("TERM", "dumb")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true);
    let mut child = cmd.spawn().map_err(|e| Error::Spawn { kind: e.kind() })?;
    let pid = child.id();

    let out_cap = Arc::new(Mutex::new(Capture::default()));
    let err_cap = Arc::new(Mutex::new(Capture::default()));
    let mut readers = Vec::new();
    if let Some(s) = child.stdout.take() {
        readers.push(tokio::spawn(read_capped(s, out_cap.clone())));
    }
    if let Some(s) = child.stderr.take() {
        readers.push(tokio::spawn(read_capped(s, err_cap.clone())));
    }

    let waited =
        tokio::time::timeout(Duration::from_secs(request.timeout_secs), child.wait()).await;
    let (exit_code, timed_out) = match waited {
        Ok(Ok(status)) => (status.code(), false),
        Ok(Err(e)) => return Err(Error::Spawn { kind: e.kind() }),
        Err(_) => {
            if let Some(pid) = pid.and_then(|p| i32::try_from(p).ok()) {
                let _ = killpg(Pid::from_raw(pid), Signal::SIGKILL);
            }
            let _ = child.kill().await;
            let _ = child.wait().await;
            (None, true)
        }
    };

    // Background children may keep the pipes open; keep whatever was captured after the grace.
    let drain = async {
        for r in &mut readers {
            let _ = r.await;
        }
    };
    if tokio::time::timeout(DRAIN_GRACE, drain).await.is_err() {
        for r in &readers {
            r.abort();
        }
    }

    Ok(ExecOutput {
        exit_code,
        stdout: render(&out_cap),
        stderr: render(&err_cap),
        timed_out,
    })
}

impl Sandbox for LocalSandbox {
    fn create(&self, spec: SandboxSpec) -> BoxFuture<'_, Result<SandboxId>> {
        Box::pin(async move {
            if spec.base_rev.is_some() {
                return Err(Error::Unsupported("git worktree sandboxes"));
            }
            let root = std::fs::canonicalize(&spec.repo)
                .map_err(|e| Error::InvalidRequest(format!("repo {}: {e}", spec.repo.display())))?;
            if !root.is_dir() {
                return Err(Error::InvalidRequest(format!(
                    "repo is not a directory: {}",
                    root.display()
                )));
            }
            let bwrap = match &spec.confinement {
                Confinement::None => None,
                Confinement::Bubblewrap { extra_ro_paths } => {
                    let extra_ro = bwrap_paths(&root, extra_ro_paths)?;
                    probe(&self.bwrap_program).await?;
                    Some(BwrapProfile {
                        program: self.bwrap_program.clone(),
                        network: spec.network,
                        extra_ro,
                    })
                }
            };
            let id = SandboxId(format!(
                "local-{}",
                self.next.fetch_add(1, Ordering::Relaxed)
            ));
            self.roots().insert(id.clone(), Entry { root, bwrap });
            Ok(id)
        })
    }

    fn exec<'a>(
        &'a self,
        id: &'a SandboxId,
        request: ExecRequest,
    ) -> BoxFuture<'a, Result<ExecOutput>> {
        Box::pin(async move {
            let entry = self
                .roots()
                .get(id)
                .cloned()
                .ok_or_else(|| Error::NotFound(id.clone()))?;
            run(entry, request).await
        })
    }

    fn destroy<'a>(&'a self, id: &'a SandboxId) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            self.roots().remove(id);
            Ok(())
        })
    }
}
