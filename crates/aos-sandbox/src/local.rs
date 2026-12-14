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

const OUTPUT_CAP: usize = 64 * 1024;
const DRAIN_GRACE: Duration = Duration::from_secs(2);
const DEFAULT_BWRAP: &str = "bwrap";

#[derive(Debug, Clone)]
struct BwrapProfile {
    program: PathBuf,
    network: bool,
    extra_ro: Vec<PathBuf>,
}

#[derive(Debug, Clone)]
struct Worktree {
    repo: PathBuf,
    path: PathBuf,
}

#[derive(Debug, Clone)]
struct Entry {
    root: PathBuf,
    bwrap: Option<BwrapProfile>,
    cargo_home: Option<PathBuf>,
    env: Vec<(String, String)>,
    worktree: Option<Worktree>,
}

#[derive(Debug)]
pub struct LocalSandbox {
    next: AtomicU64,
    roots: Mutex<HashMap<SandboxId, Entry>>,
    bwrap_program: PathBuf,
    cargo_home: Option<PathBuf>,
    env: Vec<(String, String)>,
}

impl Default for LocalSandbox {
    fn default() -> Self {
        Self {
            next: AtomicU64::new(0),
            roots: Mutex::new(HashMap::new()),
            bwrap_program: PathBuf::from(DEFAULT_BWRAP),
            cargo_home: None,
            env: Vec::new(),
        }
    }
}

impl LocalSandbox {
    #[must_use]
    pub fn with_bwrap_program(mut self, path: impl Into<PathBuf>) -> Self {
        self.bwrap_program = path.into();
        self
    }

    #[must_use]
    pub fn with_cargo_home(mut self, cargo_home: Option<PathBuf>) -> Self {
        self.cargo_home = cargo_home;
        self
    }

    pub fn with_env(mut self, env: Vec<(String, String)>) -> Result<Self> {
        for (name, value) in &env {
            check_env(name, value)?;
        }
        self.env = env;
        Ok(self)
    }

    fn roots(&self) -> MutexGuard<'_, HashMap<SandboxId, Entry>> {
        self.roots.lock().unwrap_or_else(|e| e.into_inner())
    }
}

const RESERVED_ENV: [&str; 7] = [
    "PATH",
    "HOME",
    "LANG",
    "TERM",
    "PWD",
    "CARGO_HOME",
    "CARGO_NET_OFFLINE",
];
const SECRET_PARTS: [&str; 4] = ["KEY", "TOKEN", "SECRET", "PASSWORD"];
const SECRET_PREFIXES: [&str; 3] = ["ANTHROPIC_", "JEV_", "AOS_GATEWAY_"];

pub fn is_secret_env_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    SECRET_PARTS.iter().any(|p| upper.contains(p))
        || SECRET_PREFIXES.iter().any(|p| upper.starts_with(p))
}

pub fn check_env(name: &str, value: &str) -> Result<()> {
    let valid = name
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !valid {
        return Err(Error::InvalidRequest(format!(
            "env name {name:?} is not [A-Za-z_][A-Za-z0-9_]*"
        )));
    }
    if is_secret_env_name(name) {
        return Err(Error::InvalidRequest(format!(
            "env {name} looks like a secret and never enters a sandbox"
        )));
    }
    if RESERVED_ENV.contains(&name.to_ascii_uppercase().as_str()) {
        return Err(Error::InvalidRequest(format!(
            "env {name} is set by the sandbox itself"
        )));
    }
    if value.contains('\0') {
        return Err(Error::InvalidRequest(format!(
            "env {name} has a NUL byte in its value"
        )));
    }
    Ok(())
}

fn user_home() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    if home.as_os_str().is_empty() {
        return None;
    }
    Some(std::fs::canonicalize(&home).unwrap_or(home))
}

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

fn checked_cargo_home(cargo_home: Option<&Path>) -> Result<Option<PathBuf>> {
    let Some(p) = cargo_home else {
        return Ok(None);
    };
    if !p.is_absolute() {
        return Err(Error::InvalidRequest(format!(
            "cargo home is not absolute: {}",
            p.display()
        )));
    }
    let Ok(c) = std::fs::canonicalize(p) else {
        return Ok(None);
    };
    if !c.is_dir() {
        return Ok(None);
    }
    check_bind(&c, user_home().as_deref(), "cargo home")?;
    Ok(Some(c))
}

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

fn linked_git_dirs(root: &Path) -> Vec<PathBuf> {
    let dot_git = root.join(".git");
    if !std::fs::symlink_metadata(&dot_git).is_ok_and(|m| m.is_file()) {
        return Vec::new();
    }
    let Ok(text) = std::fs::read_to_string(&dot_git) else {
        return Vec::new();
    };
    let Some(target) = text
        .lines()
        .find_map(|l| l.strip_prefix("gitdir:"))
        .map(str::trim)
        .filter(|t| !t.is_empty())
    else {
        return Vec::new();
    };
    let Ok(gitdir) = std::fs::canonicalize(root.join(target)) else {
        return Vec::new();
    };
    let common = std::fs::read_to_string(gitdir.join("commondir"))
        .ok()
        .map(|c| c.trim().to_owned())
        .filter(|c| !c.is_empty())
        .and_then(|c| std::fs::canonicalize(gitdir.join(c)).ok());
    let mut out: Vec<PathBuf> = Vec::new();
    for dir in common.into_iter().chain([gitdir]) {
        if dir.starts_with(root) || out.iter().any(|o| dir.starts_with(o)) {
            continue;
        }
        out.push(dir);
    }
    out
}

fn is_commit_id(rev: &str) -> bool {
    matches!(rev.len(), 40 | 64) && rev.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

async fn git(repo: &Path, op: &'static str, args: &[&std::ffi::OsStr]) -> Result<()> {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
        ])
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_COMMON_DIR")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|e| Error::Spawn { kind: e.kind() })?;
    if out.status.success() {
        return Ok(());
    }
    let mut stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    stderr.truncate(stderr.floor_char_boundary(4096));
    Err(Error::Git {
        op,
        code: out.status.code(),
        stderr,
    })
}

async fn add_worktree(repo: &Path, rev: &str, path: &Path) -> Result<Worktree> {
    if !is_commit_id(rev) {
        return Err(Error::InvalidRequest(format!(
            "base_rev is not a full commit id: {rev:?}"
        )));
    }
    if !path.is_absolute() {
        return Err(Error::InvalidRequest(format!(
            "worktree path is not absolute: {}",
            path.display()
        )));
    }
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(Error::InvalidRequest(format!(
            "worktree path has no parent: {}",
            path.display()
        )));
    };
    std::fs::create_dir_all(parent)
        .map_err(|e| Error::InvalidRequest(format!("worktree parent {}: {e}", parent.display())))?;
    let parent = std::fs::canonicalize(parent)
        .map_err(|e| Error::InvalidRequest(format!("worktree parent {}: {e}", parent.display())))?;
    let full = parent.join(name);
    if full.starts_with(repo) || repo.starts_with(&full) {
        return Err(Error::InvalidRequest(format!(
            "worktree {} overlaps the repo {}",
            full.display(),
            repo.display()
        )));
    }
    if std::fs::symlink_metadata(&full).is_ok() {
        remove_worktree(repo, &full).await?;
    }
    git(
        repo,
        "worktree add",
        &[
            "worktree".as_ref(),
            "add".as_ref(),
            "--detach".as_ref(),
            full.as_os_str(),
            rev.as_ref(),
        ],
    )
    .await?;
    let path = std::fs::canonicalize(&full)
        .map_err(|e| Error::InvalidRequest(format!("worktree {}: {e}", full.display())))?;
    Ok(Worktree {
        repo: repo.to_path_buf(),
        path,
    })
}

pub async fn remove_worktree(repo: &Path, path: &Path) -> Result<()> {
    let removed = git(
        repo,
        "worktree remove",
        &[
            "worktree".as_ref(),
            "remove".as_ref(),
            "--force".as_ref(),
            path.as_os_str(),
        ],
    )
    .await;
    if std::fs::symlink_metadata(path).is_ok() {
        std::fs::remove_dir_all(path).map_err(|e| {
            Error::InvalidRequest(format!("cannot remove worktree {}: {e}", path.display()))
        })?;
    }
    let pruned = git(
        repo,
        "worktree prune",
        &["worktree".as_ref(), "prune".as_ref()],
    )
    .await;
    match (removed, pruned) {
        (_, Ok(())) | (Ok(()), _) => Ok(()),
        (Err(_), Err(e)) => Err(e),
    }
}

async fn run(entry: Entry, request: ExecRequest) -> Result<ExecOutput> {
    let root = entry.root.clone();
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
            entry.cargo_home.as_deref(),
            &entry.env,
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
    if entry.bwrap.is_none()
        && let Some(home) = &entry.cargo_home
    {
        cmd.env("CARGO_HOME", home);
    }
    if entry.bwrap.is_none() {
        cmd.envs(entry.env.iter().map(|(k, v)| (k, v)));
    }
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
            let repo = std::fs::canonicalize(&spec.repo)
                .map_err(|e| Error::InvalidRequest(format!("repo {}: {e}", spec.repo.display())))?;
            if !repo.is_dir() {
                return Err(Error::InvalidRequest(format!(
                    "repo is not a directory: {}",
                    repo.display()
                )));
            }
            let cargo_home = checked_cargo_home(self.cargo_home.as_deref())?;
            let worktree = match &spec.base_rev {
                None => None,
                Some(rev) => {
                    let path = spec.worktree.as_deref().ok_or_else(|| {
                        Error::InvalidRequest("a base_rev needs a worktree path".to_owned())
                    })?;
                    Some(add_worktree(&repo, rev, path).await?)
                }
            };
            let root = worktree
                .as_ref()
                .map_or_else(|| repo.clone(), |w| w.path.clone());
            let bwrap = match &spec.confinement {
                Confinement::None => None,
                Confinement::Bubblewrap { extra_ro_paths } => {
                    let mut extra = extra_ro_paths.clone();
                    if worktree.is_some() && repo.join(".git").is_dir() {
                        extra.push(repo.join(".git"));
                    }
                    for dir in linked_git_dirs(&root) {
                        if !extra.contains(&dir) {
                            extra.push(dir);
                        }
                    }
                    let checked = match bwrap_paths(&root, &extra) {
                        Ok(paths) => probe(&self.bwrap_program).await.map(|()| paths),
                        Err(e) => Err(e),
                    };
                    let extra_ro = match checked {
                        Ok(paths) => paths,
                        Err(e) => {
                            if let Some(w) = &worktree {
                                let _ = remove_worktree(&w.repo, &w.path).await;
                            }
                            return Err(e);
                        }
                    };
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
            self.roots().insert(
                id.clone(),
                Entry {
                    root,
                    bwrap,
                    cargo_home,
                    env: self.env.clone(),
                    worktree,
                },
            );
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
            let entry = self.roots().remove(id);
            match entry.and_then(|e| e.worktree) {
                Some(w) => remove_worktree(&w.repo, &w.path).await,
                None => Ok(()),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "init.defaultBranch=main",
            ])
            .args(args)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn linked_worktree_resolves_the_common_git_dir() {
        let repo = tempfile::tempdir().unwrap();
        git(repo.path(), &["init", "-q"]);
        std::fs::write(repo.path().join("f.txt"), "x").unwrap();
        git(repo.path(), &["add", "-A"]);
        git(repo.path(), &["commit", "-q", "-m", "base"]);
        let outside = tempfile::tempdir().unwrap();
        let wt = outside.path().join("wt");
        git(
            repo.path(),
            &["worktree", "add", "-q", "--detach", wt.to_str().unwrap()],
        );
        let wt = std::fs::canonicalize(&wt).unwrap();
        let common = std::fs::canonicalize(repo.path().join(".git")).unwrap();
        assert_eq!(linked_git_dirs(&wt), vec![common]);
        let main = std::fs::canonicalize(repo.path()).unwrap();
        assert!(linked_git_dirs(&main).is_empty());
        assert!(linked_git_dirs(outside.path()).is_empty());
    }

    #[test]
    fn gitdir_inside_the_root_or_unresolvable_adds_nothing() {
        let root = tempfile::tempdir().unwrap();
        let root_path = std::fs::canonicalize(root.path()).unwrap();
        std::fs::create_dir_all(root_path.join("inner")).unwrap();
        std::fs::write(root_path.join(".git"), "gitdir: inner\n").unwrap();
        assert!(linked_git_dirs(&root_path).is_empty());
        std::fs::write(root_path.join(".git"), "gitdir: /nonexistent/aos\n").unwrap();
        assert!(linked_git_dirs(&root_path).is_empty());
        let other = tempfile::tempdir().unwrap();
        let other_path = std::fs::canonicalize(other.path()).unwrap();
        std::fs::write(
            root_path.join(".git"),
            format!("gitdir: {}\n", other_path.display()),
        )
        .unwrap();
        assert_eq!(linked_git_dirs(&root_path), vec![other_path]);
    }
}
