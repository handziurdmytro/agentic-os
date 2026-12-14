use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use aos_core::{NodeId, RequestId};
use aos_sandbox::{SandboxId, SandboxSpec};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use crate::WorktreeDeps;

pub const MAX_PARALLEL: usize = 8;

const OWNER: &str = "owner";

static LIVE: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

fn live() -> std::sync::MutexGuard<'static, BTreeSet<PathBuf>> {
    LIVE.lock().unwrap_or_else(|e| e.into_inner())
}

fn has_wildcard(part: &str) -> bool {
    part.contains(['*', '?', '[', ']', '{', '}', '!'])
}

fn parts(glob: &str) -> Option<(Vec<&str>, bool)> {
    let trimmed = glob.trim().trim_end_matches('/');
    let mut out = Vec::new();
    let mut wild = false;
    for c in Path::new(trimmed).components() {
        match c {
            Component::CurDir => {}
            Component::Normal(p) => {
                let p = p.to_str()?;
                if has_wildcard(p) {
                    wild = true;
                    break;
                }
                out.push(p);
            }
            _ => return None,
        }
    }
    if out.is_empty() && !wild {
        return None;
    }
    Some((out, wild))
}

fn globs_may_overlap(a: &str, b: &str) -> bool {
    let (Some((pa, _)), Some((pb, _))) = (parts(a), parts(b)) else {
        return true;
    };
    let n = pa.len().min(pb.len());
    pa[..n] == pb[..n]
}

pub fn lane_write(write: &[String], shared: &[String]) -> Vec<String> {
    write
        .iter()
        .filter(|w| !shared.iter().any(|s| s.trim() == w.trim()))
        .cloned()
        .collect()
}

pub fn scopes_may_overlap(a: &[String], b: &[String]) -> bool {
    if a.is_empty() || b.is_empty() {
        return true;
    }
    a.iter().any(|x| b.iter().any(|y| globs_may_overlap(x, y)))
}

struct Git<'a> {
    dir: &'a Path,
    env: Vec<(&'static str, String)>,
    stdin: Option<&'a [u8]>,
}

struct GitOut {
    ok: bool,
    stdout: Vec<u8>,
    stderr: String,
}

impl<'a> Git<'a> {
    fn at(dir: &'a Path) -> Self {
        Self {
            dir,
            env: Vec::new(),
            stdin: None,
        }
    }

    fn env(mut self, key: &'static str, value: impl Into<String>) -> Self {
        self.env.push((key, value.into()));
        self
    }

    fn stdin(mut self, input: &'a [u8]) -> Self {
        self.stdin = Some(input);
        self
    }

    async fn raw(&self, args: &[&str]) -> Result<GitOut, String> {
        let mut cmd = Command::new("git");
        cmd.arg("-C")
            .arg(self.dir)
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "core.fsmonitor=false",
                "-c",
                "core.quotepath=false",
            ])
            .args(args)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("LC_ALL", "C")
            .stdin(if self.stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        for (k, v) in &self.env {
            cmd.env(k, v);
        }
        let mut child = cmd.spawn().map_err(|e| format!("cannot run git: {e}"))?;
        if let (Some(input), Some(mut pipe)) = (self.stdin, child.stdin.take()) {
            pipe.write_all(input)
                .await
                .map_err(|e| format!("cannot write to git: {e}"))?;
            drop(pipe);
        }
        let out = child
            .wait_with_output()
            .await
            .map_err(|e| format!("cannot run git: {e}"))?;
        Ok(GitOut {
            ok: out.status.success(),
            stdout: out.stdout,
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        })
    }

    async fn run(&self, args: &[&str]) -> Result<Vec<u8>, String> {
        let out = self.raw(args).await?;
        if out.ok {
            return Ok(out.stdout);
        }
        Err(format!(
            "git {} failed: {}",
            args.first().copied().unwrap_or_default(),
            out.stderr.lines().next().unwrap_or_default()
        ))
    }

    async fn text(&self, args: &[&str]) -> Result<String, String> {
        let out = self.run(args).await?;
        Ok(String::from_utf8_lossy(&out).trim().to_owned())
    }
}

pub(crate) struct Place {
    pub(crate) sandbox: SandboxId,
    pub(crate) root: PathBuf,
    base: String,
}

pub(crate) struct Lanes {
    deps: WorktreeDeps,
    repo: PathBuf,
    dir: PathBuf,
    pub(crate) width: usize,
    gate: tokio::sync::Mutex<()>,
    next: AtomicU64,
    request: String,
    refs: std::sync::Mutex<Vec<String>>,
}

fn pid_alive(pid: u32) -> bool {
    Path::new("/proc").join(pid.to_string()).exists()
}

fn owner_pid(dir: &Path) -> Option<Option<u32>> {
    let raw = std::fs::read_to_string(dir.join(OWNER)).ok()?;
    Some(raw.trim().parse().ok())
}

async fn prune_stale(root: &Path, repo: &Path) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    let ours = std::process::id();
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() || live().contains(&dir) {
            continue;
        }
        let Some(pid) = owner_pid(&dir) else {
            continue;
        };
        if pid.is_some_and(|p| p != ours && pid_alive(p)) {
            continue;
        }
        if let Ok(children) = std::fs::read_dir(&dir) {
            for child in children.flatten() {
                let path = child.path();
                if path.is_dir() {
                    let _ = aos_sandbox::remove_worktree(repo, &path).await;
                }
            }
        }
        if let Err(e) = std::fs::remove_dir_all(&dir) {
            tracing::info!("cannot prune the stale worktree dir {}: {e}", dir.display());
        }
    }
    let _ = Git::at(repo).run(&["worktree", "prune"]).await;
}

fn conflict_files(stderr: &str, files: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in stderr.lines() {
        let Some(rest) = line.strip_prefix("error: ") else {
            continue;
        };
        let name = match rest.strip_prefix("patch failed: ") {
            Some(p) => p.rsplit_once(':').map_or(p, |(f, _)| f),
            None => rest.split_once(": ").map_or(rest, |(f, _)| f),
        };
        if files.iter().any(|f| f == name) && !out.iter().any(|o| o == name) {
            out.push(name.to_owned());
        }
    }
    if out.is_empty() { files.to_vec() } else { out }
}

pub(crate) async fn diff_against(
    root: &Path,
    base: &str,
) -> Result<(Vec<String>, Vec<u8>), String> {
    let wt = Git::at(root).env("GIT_OPTIONAL_LOCKS", "0");
    wt.run(&["add", "-A", "--", "."]).await?;
    let names = wt
        .run(&[
            "diff",
            "--cached",
            "--name-only",
            "--no-renames",
            "-z",
            base,
        ])
        .await?;
    let files: Vec<String> = String::from_utf8_lossy(&names)
        .split('\0')
        .filter(|f| !f.is_empty())
        .map(str::to_owned)
        .collect();
    if files.is_empty() {
        return Ok((files, Vec::new()));
    }
    let patch = wt
        .run(&[
            "diff",
            "--cached",
            "--binary",
            "--no-renames",
            "--no-ext-diff",
            "--no-color",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            base,
        ])
        .await?;
    Ok((files, patch))
}

pub(crate) async fn head(root: &Path) -> Option<String> {
    Git::at(root)
        .text(&["rev-parse", "-q", "--verify", "HEAD^{commit}"])
        .await
        .ok()
        .filter(|h| !h.is_empty())
}

impl Lanes {
    pub(crate) async fn open(
        deps: &WorktreeDeps,
        workdir: &str,
        request: &RequestId,
        width: usize,
        always: bool,
    ) -> Option<Lanes> {
        let width = width.clamp(1, MAX_PARALLEL);
        if width <= 1 && !always {
            return None;
        }
        let repo = std::fs::canonicalize(workdir).ok()?;
        let top = match Git::at(&repo).text(&["rev-parse", "--show-toplevel"]).await {
            Ok(t) => std::fs::canonicalize(t).ok(),
            Err(e) => {
                tracing::info!("parallel nodes need a git repo, running sequentially: {e}");
                return None;
            }
        };
        if top.as_deref() != Some(repo.as_path()) {
            tracing::info!(
                "parallel nodes need the workdir at the repo top level, running sequentially"
            );
            return None;
        }
        if std::fs::create_dir_all(&deps.dir).is_err() {
            tracing::info!("cannot create {}, running sequentially", deps.dir.display());
            return None;
        }
        let root = std::fs::canonicalize(&deps.dir).ok()?;
        if root.starts_with(&repo) {
            tracing::info!("the worktree dir is inside the workdir, running sequentially");
            return None;
        }
        prune_stale(&root, &repo).await;
        let dir = root.join(request.as_str());
        if std::fs::create_dir_all(&dir).is_err()
            || std::fs::write(dir.join(OWNER), std::process::id().to_string()).is_err()
        {
            tracing::info!("cannot claim {}, running sequentially", dir.display());
            return None;
        }
        live().insert(dir.clone());
        Some(Lanes {
            deps: deps.clone(),
            repo,
            dir,
            width,
            gate: tokio::sync::Mutex::new(()),
            next: AtomicU64::new(0),
            request: request.as_str().to_owned(),
            refs: std::sync::Mutex::new(Vec::new()),
        })
    }

    async fn snapshot(&self) -> Result<String, String> {
        let n = self.next.fetch_add(1, Ordering::Relaxed);
        let index = self.dir.join(format!("index-{n}"));
        let _ = std::fs::remove_file(&index);
        let git = Git::at(&self.repo)
            .env("GIT_INDEX_FILE", index.to_string_lossy())
            .env("GIT_OPTIONAL_LOCKS", "0");
        let parent = git
            .text(&["rev-parse", "-q", "--verify", "HEAD^{commit}"])
            .await
            .ok()
            .filter(|p| !p.is_empty());
        let result = async {
            if parent.is_some() {
                git.run(&["read-tree", "HEAD"]).await?;
            }
            git.run(&["add", "-A", "--", "."]).await?;
            let tree = git.text(&["write-tree"]).await?;
            let mut args = vec!["commit-tree", tree.as_str(), "-m", "aos snapshot"];
            if let Some(p) = &parent {
                args.extend(["-p", p.as_str()]);
            }
            Git::at(&self.repo)
                .env("GIT_AUTHOR_NAME", "aos")
                .env("GIT_AUTHOR_EMAIL", "aos@localhost")
                .env("GIT_COMMITTER_NAME", "aos")
                .env("GIT_COMMITTER_EMAIL", "aos@localhost")
                .text(&args)
                .await
        }
        .await;
        let result = match result {
            Ok(commit) => self.pin(n, &commit).await.map(|()| commit),
            Err(e) => Err(e),
        };
        let _ = std::fs::remove_file(&index);
        result
    }

    async fn pin(&self, n: u64, commit: &str) -> Result<(), String> {
        let name = format!("refs/aos/snapshots/{}/{n}", self.request);
        Git::at(&self.repo)
            .run(&["update-ref", &name, commit])
            .await?;
        if let Ok(mut refs) = self.refs.lock() {
            refs.push(name);
        }
        Ok(())
    }

    fn unpin(&self) {
        let names = match self.refs.lock() {
            Ok(mut refs) => std::mem::take(&mut *refs),
            Err(_) => return,
        };
        if names.is_empty() {
            return;
        }
        let input: String = names.iter().map(|n| format!("delete {n}\n")).collect();
        let child = std::process::Command::new("git")
            .arg("-C")
            .arg(&self.repo)
            .args(["update-ref", "--stdin"])
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        if let Ok(mut child) = child {
            if let Some(mut pipe) = child.stdin.take() {
                use std::io::Write;
                let _ = pipe.write_all(input.as_bytes());
            }
            let _ = child.wait();
        }
    }

    pub(crate) async fn base(&self) -> Result<String, String> {
        let _gate = self.gate.lock().await;
        self.snapshot().await
    }

    pub(crate) fn repo(&self) -> &Path {
        &self.repo
    }

    pub(crate) async fn enter(&self, node: &NodeId, attempt: usize) -> Result<Place, String> {
        let base = self.base().await?;
        let path = self.dir.join(format!("{node}-{attempt}"));
        let spec = SandboxSpec {
            repo: self.repo.clone(),
            base_rev: Some(base.clone()),
            worktree: Some(path.clone()),
            ..self.deps.spec.clone()
        };
        let sandbox = self
            .deps
            .sandbox
            .create(spec)
            .await
            .map_err(|e| e.to_string())?;
        let root = std::fs::canonicalize(&path).unwrap_or(path);
        Ok(Place {
            sandbox,
            root,
            base,
        })
    }

    pub(crate) async fn merge(&self, place: &Place) -> Result<Vec<String>, String> {
        let (files, patch) = diff_against(&place.root, &place.base)
            .await
            .map_err(|e| format!("merge failed: {e}"))?;
        if files.is_empty() {
            return Ok(files);
        }
        self.apply(&files, &patch).await?;
        Ok(files)
    }

    pub(crate) async fn apply(&self, files: &[String], patch: &[u8]) -> Result<(), String> {
        let failed = |e: String| format!("merge failed: {e}");
        let _gate = self.gate.lock().await;
        let apply = ["apply", "--binary", "--whitespace=nowarn"];
        let check = Git::at(&self.repo)
            .stdin(patch)
            .raw(&[apply[0], apply[1], apply[2], "--check", "-"])
            .await
            .map_err(failed)?;
        if !check.ok {
            return Err(format!(
                "merge conflict: {}",
                conflict_files(&check.stderr, files).join(", ")
            ));
        }
        Git::at(&self.repo)
            .stdin(patch)
            .run(&[apply[0], apply[1], apply[2], "-"])
            .await
            .map_err(failed)?;
        Ok(())
    }

    pub(crate) async fn leave(&self, place: Place) {
        if let Err(e) = self.deps.sandbox.destroy(&place.sandbox).await {
            tracing::info!("cannot remove the worktree {}: {e}", place.root.display());
        }
    }
}

impl Drop for Lanes {
    fn drop(&mut self) {
        live().remove(&self.dir);
        self.unpin();
        let only_owner = std::fs::read_dir(&self.dir).is_ok_and(|entries| {
            entries
                .flatten()
                .all(|e| e.file_name() == std::ffi::OsStr::new(OWNER))
        });
        if only_owner {
            let _ = std::fs::remove_file(self.dir.join(OWNER));
            let _ = std::fs::remove_dir(&self.dir);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| (*x).to_owned()).collect()
    }

    #[test]
    fn empty_scope_overlaps_everything() {
        assert!(scopes_may_overlap(&s(&[]), &s(&["src/a.rs"])));
        assert!(scopes_may_overlap(&s(&["src/a.rs"]), &s(&[])));
    }

    #[test]
    fn disjoint_literals_and_globs_do_not_overlap() {
        assert!(!scopes_may_overlap(&s(&["src/a.rs"]), &s(&["src/b.rs"])));
        assert!(!scopes_may_overlap(
            &s(&["crates/a/**"]),
            &s(&["crates/b/**", "docs/x.md"])
        ));
        assert!(!scopes_may_overlap(&s(&["a/*.rs"]), &s(&["b/lib.rs"])));
    }

    #[test]
    fn equal_prefix_dir_and_wildcards_overlap() {
        assert!(scopes_may_overlap(&s(&["src/a.rs"]), &s(&["./src/a.rs"])));
        assert!(scopes_may_overlap(&s(&["src"]), &s(&["src/a.rs"])));
        assert!(scopes_may_overlap(&s(&["src/"]), &s(&["src/a.rs"])));
        assert!(scopes_may_overlap(&s(&["src/*.rs"]), &s(&["src/a.rs"])));
        assert!(scopes_may_overlap(&s(&["**/*.rs"]), &s(&["docs/a.md"])));
        assert!(scopes_may_overlap(&s(&["sr?/a.rs"]), &s(&["src/b.rs"])));
        assert!(scopes_may_overlap(&s(&["../x"]), &s(&["y"])));
        assert!(scopes_may_overlap(&s(&["/abs"]), &s(&["y"])));
    }

    #[test]
    fn conflict_files_come_from_git_apply_errors() {
        let files = s(&["a.txt", "b.txt"]);
        let err = "error: patch failed: a.txt:1\nerror: a.txt: patch does not apply\n";
        assert_eq!(conflict_files(err, &files), ["a.txt"]);
        assert_eq!(
            conflict_files(
                "error: b.txt: already exists in working directory\n",
                &files
            ),
            ["b.txt"]
        );
        assert_eq!(conflict_files("fatal: odd", &files), ["a.txt", "b.txt"]);
    }
}
