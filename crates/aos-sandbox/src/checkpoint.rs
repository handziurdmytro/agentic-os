use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;
use std::io::{ErrorKind, Write as _};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::io::AsyncWriteExt;
use tokio::sync::Mutex;

const HEAD_REF: &str = "refs/aos/head";
const UNDO_PREFIX: &str = "refs/aos/undo/";
const EMPTY_HOOKS: &str = "aos-empty-hooks";
/// Bytes of git stderr kept in `Error::Git` (unchecked).
const STDERR_CAP: usize = 4 * 1024;
/// Valid only because `open` pins `--object-format=sha1` (unchecked).
const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
const FALLBACK_PATH: &str = "/usr/local/bin:/usr/bin:/bin";
const MODE_FILE: &str = "100644";
const MODE_EXEC: &str = "100755";
const MODE_LINK: &str = "120000";

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

type Stats = HashMap<Vec<u8>, (Option<u64>, Option<u64>)>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ChangeKind {
    Added,
    Modified,
    Deleted,
    /// Restore left the path alone: a symlink or nested repo in a parent, or a new path that is ignored (test: tests/checkpoint.rs::symlink_not_followed, tests/checkpoint.rs::nested_git_repo_untouched, tests/checkpoint.rs::gitignored_files_untouched).
    /// Also a file in a parent, a `.git` component, a directory leaf, a mode other than file, exec or symlink, a delete whose leaf is gone, or an I/O failure (unchecked).
    Conflict,
    #[serde(other)]
    Unknown,
}

/// `added`/`removed` count lines (test: tests/checkpoint.rs::diff_stat_lists_changes).
/// Both are `None` for binary files and conflicts (unchecked).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileChange {
    pub path: String,
    pub kind: ChangeKind,
    pub added: Option<u64>,
    pub removed: Option<u64>,
}

/// Restoring `undo` returns the workdir to its state before this restore (test: tests/checkpoint.rs::undo_returns_pre_restore_state).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoreOutcome {
    pub undo: String,
    pub changes: Vec<FileChange>,
}

/// Git runs with a cleared env and an empty hooks dir, so user config and hooks never apply (test: tests/checkpoint.rs::hooks_never_run).
/// Snapshots skip ignored files, `.git` and nested repos (test: tests/checkpoint.rs::gitignored_files_untouched, tests/checkpoint.rs::nested_git_repo_untouched, tests/checkpoint.rs::workdir_git_dir_untouched).
/// Hazard: calls are serialized per instance only; two instances on one workdir share the shadow index (unchecked).
#[derive(Debug)]
pub struct GitCheckpoints {
    git_dir: PathBuf,
    work_tree: PathBuf,
    hooks_dir: PathBuf,
    path_env: OsString,
    lock: Mutex<()>,
}

enum Op {
    Write { mode: &'static str, oid: String },
    Delete,
    Skip,
}

struct Planned {
    path: Vec<u8>,
    change: FileChange,
    op: Op,
}

struct Delta {
    path: Vec<u8>,
    kind: ChangeKind,
    new_mode: String,
    new_oid: String,
}

impl GitCheckpoints {
    /// Refuses a `state_dir` equal to or inside the work tree with `InvalidRequest` and creates nothing then (test: tests/checkpoint.rs::state_dir_inside_workdir_refused).
    /// One shadow repo per canonical work tree, shared by every session on it (unchecked).
    pub fn open(state_dir: &Path, work_tree: &Path) -> Result<Self> {
        let work = std::fs::canonicalize(work_tree).map_err(|e| {
            Error::InvalidRequest(format!("work tree {}: {e}", work_tree.display()))
        })?;
        if !std::fs::metadata(&work).is_ok_and(|m| m.is_dir()) {
            return Err(Error::InvalidRequest(format!(
                "work tree is not a directory: {}",
                work.display()
            )));
        }
        let state = canonical_lenient(state_dir)?;
        if state.starts_with(&work) {
            return Err(Error::InvalidRequest(format!(
                "state dir {} is inside the work tree {}",
                state.display(),
                work.display()
            )));
        }
        let digest = Sha256::digest(work.as_os_str().as_bytes());
        let mut name = String::new();
        for b in digest.iter().take(8) {
            let _ = write!(name, "{b:02x}");
        }
        name.push_str(".git");
        let git_dir = state.join("checkpoints").join(name);
        if work.starts_with(&git_dir) {
            return Err(Error::InvalidRequest(format!(
                "work tree {} is inside the checkpoint repo",
                work.display()
            )));
        }
        let hooks_dir = git_dir.join(EMPTY_HOOKS);
        std::fs::create_dir_all(&hooks_dir).map_err(|e| {
            Error::Unavailable(format!("checkpoint dir {}: {e}", hooks_dir.display()))
        })?;
        if std::fs::canonicalize(&git_dir).ok().as_deref() != Some(git_dir.as_path()) {
            return Err(Error::InvalidRequest(format!(
                "checkpoint dir moved while opening: {}",
                git_dir.display()
            )));
        }
        let path_env = std::env::var_os("PATH")
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| OsString::from(FALLBACK_PATH));
        let me = Self {
            git_dir,
            work_tree: work,
            hooks_dir,
            path_env,
            lock: Mutex::new(()),
        };
        let out = me
            .command(false)
            .args([
                "init",
                "--bare",
                "-q",
                "--object-format=sha1",
                "--template=",
            ])
            .output()
            .map_err(|e| Error::Unavailable(format!("cannot run git: {e}")))?;
        if !out.status.success() {
            return Err(git_error("init", out.status.code(), &out.stderr));
        }
        Ok(me)
    }

    /// Each new commit's parent is the previous `refs/aos/head` (unchecked).
    pub async fn snapshot(&self) -> Result<String> {
        let _guard = self.lock.lock().await;
        let tree = self.stage_tree().await?;
        let head = self.head().await?;
        let commit = self
            .commit_tree(&tree, head.as_deref(), "aos snapshot")
            .await?;
        self.update_ref(HEAD_REF, &commit, head.as_deref()).await?;
        Ok(commit)
    }

    /// Ids are checked as 40 or 64 lowercase hex before any git call (test: tests/checkpoint.rs::rejects_non_hex_commit).
    pub async fn diff_stat(&self, from: &str, to: &str) -> Result<Vec<FileChange>> {
        check_oid(from)?;
        check_oid(to)?;
        let _guard = self.lock.lock().await;
        let from = self.resolve_commit(from).await?;
        let to = self.resolve_commit(to).await?;
        let (deltas, stats) = self.diff(&from, &to).await?;
        Ok(deltas
            .into_iter()
            .map(|d| change(&d.path, d.kind, &stats))
            .collect())
    }

    /// Equals the `changes` that `restore` would return for an unchanged workdir (test: tests/checkpoint.rs::plan_matches_restore).
    pub async fn plan_restore(&self, target: &str) -> Result<Vec<FileChange>> {
        check_oid(target)?;
        let _guard = self.lock.lock().await;
        let target = self.resolve_commit(target).await?;
        let (_, _, planned) = self.plan(&target).await?;
        Ok(planned.into_iter().map(|p| p.change).collect())
    }

    /// Order: undo commit under `refs/aos/undo/<unix_ms>`, writes, deletes, then head moves to `target` (unchecked).
    /// Deletes only paths in the head snapshot and not in `target` (test: tests/checkpoint.rs::unseen_file_survives_restore).
    /// Hazard: never writes or deletes through a symlink, `.git` or a nested repo; such paths become `Conflict` (test: tests/checkpoint.rs::symlink_not_followed, tests/checkpoint.rs::nested_git_repo_untouched, src/checkpoint.rs::tests::path_safe_clauses).
    /// Hazard: a parent swapped for a symlink between the check and the rename is followed (unchecked).
    pub async fn restore(&self, target: &str) -> Result<RestoreOutcome> {
        check_oid(target)?;
        let _guard = self.lock.lock().await;
        let target = self.resolve_commit(target).await?;
        let (tree, head, planned) = self.plan(&target).await?;
        let undo = self.commit_tree(&tree, head.as_deref(), "aos undo").await?;
        self.create_undo_ref(&undo).await?;
        let blobs = self.fetch_blobs(&planned).await?;
        let root = self.work_tree.clone();
        let changes = blocking(move || apply(&root, planned, &blobs)).await?;
        self.update_ref(HEAD_REF, &target, head.as_deref()).await?;
        Ok(RestoreOutcome { undo, changes })
    }

    fn command(&self, with_work_tree: bool) -> std::process::Command {
        let mut c = std::process::Command::new("git");
        c.env_clear()
            .env("PATH", &self.path_env)
            .env("GIT_DIR", &self.git_dir)
            .env("HOME", &self.git_dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("LC_ALL", "C")
            .env("GIT_AUTHOR_NAME", "aos")
            .env("GIT_AUTHOR_EMAIL", "aos@localhost")
            .env("GIT_COMMITTER_NAME", "aos")
            .env("GIT_COMMITTER_EMAIL", "aos@localhost");
        if with_work_tree {
            c.env("GIT_WORK_TREE", &self.work_tree)
                .env("GIT_INDEX_FILE", self.git_dir.join("index"))
                .current_dir(&self.work_tree);
        } else if let Some(parent) = self.git_dir.parent() {
            c.current_dir(parent);
        }
        let mut hooks = OsString::from("core.hooksPath=");
        hooks.push(&self.hooks_dir);
        c.arg("-c")
            .arg(hooks)
            .args(["-c", "core.fsmonitor=false"])
            .args(["-c", "core.autocrlf=false"])
            .args(["-c", "core.symlinks=true"])
            .args(["-c", "commit.gpgsign=false"])
            .arg(format!("--attr-source={EMPTY_TREE}"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        c
    }

    async fn run<I, S>(
        &self,
        op: &'static str,
        args: I,
        input: Option<Vec<u8>>,
        also_ok: &[i32],
    ) -> Result<(i32, Vec<u8>)>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let mut cmd = tokio::process::Command::from(self.command(true));
        cmd.args(args).kill_on_drop(true);
        if input.is_some() {
            cmd.stdin(Stdio::piped());
        }
        let mut child = cmd.spawn().map_err(|e| Error::Spawn { kind: e.kind() })?;
        let stdin = child.stdin.take();
        let feed = async move {
            if let (Some(mut pipe), Some(data)) = (stdin, input) {
                pipe.write_all(&data).await?;
            }
            Ok::<(), std::io::Error>(())
        };
        let (fed, out) = tokio::join!(feed, child.wait_with_output());
        let out = out.map_err(|e| Error::Spawn { kind: e.kind() })?;
        let code = out.status.code();
        match code {
            Some(c) if c == 0 || also_ok.contains(&c) => {
                fed.map_err(|e| Error::Spawn { kind: e.kind() })?;
                Ok((c, out.stdout))
            }
            _ => Err(git_error(op, code, &out.stderr)),
        }
    }

    async fn stage_tree(&self) -> Result<String> {
        let (_, listing) = self
            .run(
                "ls-files",
                ["ls-files", "-z", "-c", "-o", "--exclude-standard"],
                None,
                &[],
            )
            .await?;
        let root = self.work_tree.clone();
        let nested = blocking(move || nested_repos(&root, &split_nul(&listing))).await?;
        let (_, ignored) = self
            .run(
                "ls-files",
                ["ls-files", "-z", "-c", "-i", "--exclude-standard"],
                None,
                &[],
            )
            .await?;
        let mut drop = Vec::new();
        for p in nested.iter().map(Vec::as_slice).chain(split_nul(&ignored)) {
            push_spec(&mut drop, b":(top,literal)", p);
        }
        if !drop.is_empty() {
            self.run(
                "rm",
                [
                    "rm",
                    "--cached",
                    "-f",
                    "-r",
                    "-q",
                    "--ignore-unmatch",
                    "--pathspec-from-file=-",
                    "--pathspec-file-nul",
                ],
                Some(drop),
                &[],
            )
            .await?;
        }
        let mut add = b":(top)\0".to_vec();
        for p in &nested {
            push_spec(&mut add, b":(top,exclude,literal)", p);
        }
        self.run(
            "add",
            ["add", "-A", "--pathspec-from-file=-", "--pathspec-file-nul"],
            Some(add),
            &[],
        )
        .await?;
        let (_, tree) = self.run("write-tree", ["write-tree"], None, &[]).await?;
        Ok(trimmed(&tree))
    }

    async fn head(&self) -> Result<Option<String>> {
        let (code, out) = self
            .run(
                "rev-parse",
                ["rev-parse", "-q", "--verify", "--end-of-options", HEAD_REF],
                None,
                &[1],
            )
            .await?;
        Ok((code == 0).then(|| trimmed(&out)))
    }

    async fn resolve_commit(&self, oid: &str) -> Result<String> {
        let spec = format!("{oid}^{{commit}}");
        let (code, out) = self
            .run(
                "rev-parse",
                ["rev-parse", "-q", "--verify", "--end-of-options", &spec],
                None,
                &[1],
            )
            .await?;
        if code != 0 {
            return Err(Error::InvalidRequest(format!("not a checkpoint: {oid}")));
        }
        Ok(trimmed(&out))
    }

    async fn commit_tree(&self, tree: &str, parent: Option<&str>, msg: &str) -> Result<String> {
        let mut args = vec!["commit-tree", "-m", msg];
        if let Some(p) = parent {
            args.extend(["-p", p]);
        }
        args.push(tree);
        let (_, out) = self.run("commit-tree", args, None, &[]).await?;
        Ok(trimmed(&out))
    }

    async fn update_ref(&self, name: &str, new: &str, old: Option<&str>) -> Result<()> {
        self.run(
            "update-ref",
            ["update-ref", name, new, old.unwrap_or("")],
            None,
            &[],
        )
        .await?;
        Ok(())
    }

    async fn create_undo_ref(&self, undo: &str) -> Result<()> {
        let mut ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis());
        loop {
            let name = format!("{UNDO_PREFIX}{ms}");
            let (code, _) = self
                .run(
                    "rev-parse",
                    ["rev-parse", "-q", "--verify", "--end-of-options", &name],
                    None,
                    &[1],
                )
                .await?;
            if code != 0 {
                return self.update_ref(&name, undo, None).await;
            }
            ms += 1;
        }
    }

    async fn diff(&self, from: &str, to: &str) -> Result<(Vec<Delta>, Stats)> {
        let base = ["diff-tree", "-r", "-z", "--no-renames", "--no-ext-diff"];
        let (_, raw) = self
            .run(
                "diff-tree",
                base.iter().copied().chain(["--end-of-options", from, to]),
                None,
                &[],
            )
            .await?;
        let (_, num) = self
            .run(
                "diff-tree",
                base.iter()
                    .copied()
                    .chain(["--numstat", "--end-of-options", from, to]),
                None,
                &[],
            )
            .await?;
        let deltas = parse_raw(&raw).ok_or_else(|| unparsable("diff-tree"))?;
        let stats = parse_numstat(&num).ok_or_else(|| unparsable("diff-tree"))?;
        Ok((deltas, stats))
    }

    async fn tree_paths(&self, commit: &str) -> Result<HashSet<Vec<u8>>> {
        let (_, out) = self
            .run(
                "ls-tree",
                [
                    "ls-tree",
                    "-r",
                    "-z",
                    "--name-only",
                    "--full-tree",
                    "--end-of-options",
                    commit,
                ],
                None,
                &[],
            )
            .await?;
        Ok(split_nul(&out).into_iter().map(<[u8]>::to_vec).collect())
    }

    async fn plan(&self, target: &str) -> Result<(String, Option<String>, Vec<Planned>)> {
        let tree = self.stage_tree().await?;
        let head = self.head().await?;
        let (deltas, stats) = self.diff(&tree, target).await?;
        let seen = match &head {
            Some(h) => self.tree_paths(h).await?,
            None => HashSet::new(),
        };
        let root = self.work_tree.clone();
        let mut planned = blocking(move || {
            deltas
                .into_iter()
                .filter_map(|d| classify(&root, d, &seen, &stats))
                .collect::<Vec<_>>()
        })
        .await?;
        let fresh: Vec<usize> = planned
            .iter()
            .enumerate()
            .filter(|(_, p)| matches!(p.op, Op::Write { .. }) && p.change.kind == ChangeKind::Added)
            .map(|(i, _)| i)
            .collect();
        if !fresh.is_empty() {
            let mut input = Vec::new();
            for &i in &fresh {
                push_spec(&mut input, b":(top)", &planned[i].path);
            }
            let (_, out) = self
                .run(
                    "check-ignore",
                    ["check-ignore", "-z", "-v", "-n", "--stdin"],
                    Some(input),
                    &[1],
                )
                .await?;
            let fields = split_nul(&out);
            if fields.len() != fresh.len() * 4 {
                return Err(unparsable("check-ignore"));
            }
            for (&i, rec) in fresh.iter().zip(fields.chunks(4)) {
                let pattern = rec[2];
                if !pattern.is_empty() && !pattern.starts_with(b"!") {
                    planned[i].skip();
                }
            }
        }
        Ok((tree, head, planned))
    }

    async fn fetch_blobs(&self, planned: &[Planned]) -> Result<HashMap<String, Vec<u8>>> {
        let oids: BTreeSet<&str> = planned
            .iter()
            .filter_map(|p| match &p.op {
                Op::Write { oid, .. } => Some(oid.as_str()),
                _ => None,
            })
            .collect();
        if oids.is_empty() {
            return Ok(HashMap::new());
        }
        let mut input = Vec::new();
        for oid in &oids {
            input.extend_from_slice(oid.as_bytes());
            input.push(b'\n');
        }
        let (_, out) = self
            .run("cat-file", ["cat-file", "--batch"], Some(input), &[])
            .await?;
        parse_batch(&out).ok_or_else(|| unparsable("cat-file"))
    }
}

impl Planned {
    fn skip(&mut self) {
        self.op = Op::Skip;
        self.change.kind = ChangeKind::Conflict;
        self.change.added = None;
        self.change.removed = None;
    }
}

fn check_oid(oid: &str) -> Result<()> {
    let hex = oid
        .bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if hex && (oid.len() == 40 || oid.len() == 64) {
        Ok(())
    } else {
        Err(Error::InvalidRequest(
            "commit id must be 40 or 64 lowercase hex".to_owned(),
        ))
    }
}

fn canonical_lenient(p: &Path) -> Result<PathBuf> {
    let bad = |why: String| Error::InvalidRequest(format!("state dir {}: {why}", p.display()));
    let mut missing: Vec<OsString> = Vec::new();
    let mut cur = p.to_path_buf();
    loop {
        match std::fs::canonicalize(&cur) {
            Ok(mut out) => {
                for m in missing.iter().rev() {
                    out.push(m);
                }
                return Ok(out);
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                if std::fs::symlink_metadata(&cur).is_ok() {
                    return Err(bad("dangling symlink".to_owned()));
                }
                let (Some(parent), Some(name)) = (cur.parent(), cur.file_name()) else {
                    return Err(bad("cannot resolve".to_owned()));
                };
                missing.push(name.to_owned());
                cur = if parent.as_os_str().is_empty() {
                    PathBuf::from(".")
                } else {
                    parent.to_path_buf()
                };
            }
            Err(e) => return Err(bad(e.to_string())),
        }
    }
}

fn git_error(op: &'static str, code: Option<i32>, stderr: &[u8]) -> Error {
    let mut s = String::from_utf8_lossy(stderr).into_owned();
    if s.len() > STDERR_CAP {
        let mut cut = STDERR_CAP;
        while !s.is_char_boundary(cut) {
            cut -= 1;
        }
        s.truncate(cut);
    }
    Error::Git {
        op,
        code,
        stderr: s,
    }
}

fn unparsable(op: &'static str) -> Error {
    Error::Git {
        op,
        code: Some(0),
        stderr: "unparsable output".to_owned(),
    }
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| Error::Unavailable(format!("blocking task: {e}")))
}

fn trimmed(out: &[u8]) -> String {
    String::from_utf8_lossy(out).trim().to_owned()
}

fn split_nul(out: &[u8]) -> Vec<&[u8]> {
    if out.is_empty() {
        return Vec::new();
    }
    out.strip_suffix(b"\0")
        .unwrap_or(out)
        .split(|b| *b == 0)
        .collect()
}

fn push_spec(buf: &mut Vec<u8>, magic: &[u8], path: &[u8]) {
    buf.extend_from_slice(magic);
    buf.extend_from_slice(path);
    buf.push(0);
}

fn rel_path(root: &Path, rel: &[u8]) -> PathBuf {
    root.join(OsStr::from_bytes(rel))
}

fn ancestors(rel: &[u8]) -> impl Iterator<Item = &[u8]> {
    rel.iter()
        .enumerate()
        .filter(|(_, b)| **b == b'/')
        .map(move |(i, _)| &rel[..i])
}

/// Returns the outermost listed directories below the root that hold a `.git` entry (test: tests/checkpoint.rs::nested_git_repo_untouched).
/// Never looks below a symlink or non-directory (unchecked).
fn nested_repos(root: &Path, listing: &[&[u8]]) -> Vec<Vec<u8>> {
    let mut dirs: BTreeSet<&[u8]> = BTreeSet::new();
    for entry in listing {
        let (path, is_dir) = match entry.strip_suffix(b"/") {
            Some(p) => (p, true),
            None => (*entry, false),
        };
        dirs.extend(ancestors(path));
        if is_dir && !path.is_empty() {
            dirs.insert(path);
        }
    }
    let mut blocked: HashSet<&[u8]> = HashSet::new();
    let mut nested = Vec::new();
    for d in dirs {
        if ancestors(d).any(|a| blocked.contains(a)) {
            continue;
        }
        let p = rel_path(root, d);
        let real_dir = std::fs::symlink_metadata(&p).is_ok_and(|m| m.file_type().is_dir());
        if !real_dir {
            blocked.insert(d);
        } else if std::fs::symlink_metadata(p.join(".git")).is_ok() {
            nested.push(d.to_vec());
            blocked.insert(d);
        }
    }
    nested
}

fn parse_raw(out: &[u8]) -> Option<Vec<Delta>> {
    let fields = split_nul(out);
    let mut deltas = Vec::new();
    for pair in fields.chunks(2) {
        let [header, path] = pair else {
            return None;
        };
        let header = std::str::from_utf8(header.strip_prefix(b":")?).ok()?;
        let parts: Vec<&str> = header.split(' ').collect();
        let [_, new_mode, _, new_oid, status] = parts.as_slice() else {
            return None;
        };
        let kind = match status.as_bytes().first() {
            Some(b'A') => ChangeKind::Added,
            Some(b'M' | b'T') => ChangeKind::Modified,
            Some(b'D') => ChangeKind::Deleted,
            _ => ChangeKind::Unknown,
        };
        deltas.push(Delta {
            path: path.to_vec(),
            kind,
            new_mode: (*new_mode).to_owned(),
            new_oid: (*new_oid).to_owned(),
        });
    }
    Some(deltas)
}

fn parse_numstat(out: &[u8]) -> Option<Stats> {
    let mut map = HashMap::new();
    for rec in split_nul(out) {
        let mut parts = rec.splitn(3, |b| *b == b'\t');
        let added = parts.next()?;
        let removed = parts.next()?;
        let path = parts.next()?;
        let num = |s: &[u8]| std::str::from_utf8(s).ok()?.parse::<u64>().ok();
        map.insert(path.to_vec(), (num(added), num(removed)));
    }
    Some(map)
}

fn parse_batch(out: &[u8]) -> Option<HashMap<String, Vec<u8>>> {
    let mut map = HashMap::new();
    let mut i = 0;
    while i < out.len() {
        let nl = i + out.get(i..)?.iter().position(|b| *b == b'\n')?;
        let header = std::str::from_utf8(out.get(i..nl)?).ok()?;
        let mut parts = header.split(' ');
        let oid = parts.next()?;
        if parts.next()? != "blob" {
            return None;
        }
        let size: usize = parts.next()?.parse().ok()?;
        let start = nl + 1;
        let end = start.checked_add(size)?;
        map.insert(oid.to_owned(), out.get(start..end)?.to_vec());
        i = end + 1;
    }
    Some(map)
}

fn change(path: &[u8], kind: ChangeKind, stats: &Stats) -> FileChange {
    let (added, removed) = stats.get(path).copied().unwrap_or((None, None));
    FileChange {
        path: String::from_utf8_lossy(path).into_owned(),
        kind,
        added,
        removed,
    }
}

fn classify(root: &Path, d: Delta, seen: &HashSet<Vec<u8>>, stats: &Stats) -> Option<Planned> {
    let op = match d.kind {
        ChangeKind::Deleted if !seen.contains(&d.path) => return None,
        ChangeKind::Deleted if path_safe(root, &d.path, false) => Op::Delete,
        ChangeKind::Added | ChangeKind::Modified => {
            let mode = match d.new_mode.as_str() {
                MODE_FILE => Some(MODE_FILE),
                MODE_EXEC => Some(MODE_EXEC),
                MODE_LINK => Some(MODE_LINK),
                _ => None,
            };
            match mode {
                Some(mode) if path_safe(root, &d.path, true) => Op::Write {
                    mode,
                    oid: d.new_oid,
                },
                _ => Op::Skip,
            }
        }
        _ => Op::Skip,
    };
    let mut p = Planned {
        change: change(&d.path, d.kind, stats),
        path: d.path,
        op,
    };
    if matches!(p.op, Op::Skip) {
        p.skip();
    }
    Some(p)
}

/// True iff no component is empty, `.`, `..` or `.git` (any case), every existing parent is a real directory without a `.git` entry, and the leaf is a file or symlink, or a parent or the leaf is absent and `write` holds (test: src/checkpoint.rs::tests::path_safe_clauses, tests/checkpoint.rs::symlink_not_followed, tests/checkpoint.rs::nested_git_repo_untouched).
fn path_safe(root: &Path, rel: &[u8], write: bool) -> bool {
    let comps: Vec<&[u8]> = rel.split(|b| *b == b'/').collect();
    if comps
        .iter()
        .any(|c| c.is_empty() || *c == b"." || *c == b".." || c.eq_ignore_ascii_case(b".git"))
    {
        return false;
    }
    let mut cur = root.to_path_buf();
    for (i, c) in comps.iter().enumerate() {
        cur.push(OsStr::from_bytes(c));
        let last = i + 1 == comps.len();
        let ft = match std::fs::symlink_metadata(&cur) {
            Ok(m) => m.file_type(),
            Err(e) if e.kind() == ErrorKind::NotFound => return write,
            Err(_) => return false,
        };
        if last {
            return ft.is_file() || ft.is_symlink();
        }
        if !ft.is_dir() || std::fs::symlink_metadata(cur.join(".git")).is_ok() {
            return false;
        }
    }
    false
}

fn apply(
    root: &Path,
    mut planned: Vec<Planned>,
    blobs: &HashMap<String, Vec<u8>>,
) -> Vec<FileChange> {
    for p in &mut planned {
        if let Op::Write { mode, oid } = &p.op {
            let ok = path_safe(root, &p.path, true)
                && blobs
                    .get(oid)
                    .is_some_and(|body| write_entry(root, &p.path, mode, body).is_ok());
            if !ok {
                p.skip();
            }
        }
    }
    for p in &mut planned {
        if matches!(p.op, Op::Delete) {
            let ok = path_safe(root, &p.path, false) && delete_entry(root, &p.path).is_ok();
            if !ok {
                p.skip();
            }
        }
    }
    planned.into_iter().map(|p| p.change).collect()
}

fn write_entry(root: &Path, rel: &[u8], mode: &str, body: &[u8]) -> std::io::Result<()> {
    let full = rel_path(root, rel);
    for dir in ancestors(rel) {
        let d = rel_path(root, dir);
        match std::fs::create_dir(&d) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                if !std::fs::symlink_metadata(&d)?.file_type().is_dir() {
                    return Err(e);
                }
            }
            Err(e) => return Err(e),
        }
    }
    let (Some(parent), Some(name)) = (full.parent(), full.file_name()) else {
        return Err(ErrorKind::InvalidInput.into());
    };
    let mut tmp_name = OsString::from(".");
    tmp_name.push(name);
    tmp_name.push(format!(
        ".aos-restore-{}-{}",
        std::process::id(),
        TMP_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let tmp = parent.join(tmp_name);
    let made = if mode == MODE_LINK {
        std::os::unix::fs::symlink(OsStr::from_bytes(body), &tmp)
    } else {
        let perm = if mode == MODE_EXEC { 0o777 } else { 0o666 };
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(perm)
            .open(&tmp)
            .and_then(|mut f| f.write_all(body))
    };
    let done = made.and_then(|()| std::fs::rename(&tmp, &full));
    if done.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    done
}

fn delete_entry(root: &Path, rel: &[u8]) -> std::io::Result<()> {
    match std::fs::remove_file(rel_path(root, rel)) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let mut parents: Vec<&[u8]> = ancestors(rel).collect();
    parents.reverse();
    for dir in parents {
        if std::fs::remove_dir(rel_path(root, dir)).is_err() {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_safe_clauses() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("d")).unwrap();
        std::fs::write(root.join("d/f.txt"), "x").unwrap();
        std::fs::write(root.join("file"), "x").unwrap();
        std::os::unix::fs::symlink("d/f.txt", root.join("link")).unwrap();
        std::os::unix::fs::symlink("d", root.join("dlink")).unwrap();
        std::fs::create_dir_all(root.join("repo/.git")).unwrap();
        std::fs::write(root.join("repo/r.txt"), "x").unwrap();

        for write in [true, false] {
            assert!(path_safe(root, b"d/f.txt", write));
            assert!(path_safe(root, b"link", write));
            assert!(!path_safe(root, b"d", write));
            assert!(!path_safe(root, b"dlink/f.txt", write));
            assert!(!path_safe(root, b"file/x", write));
            assert!(!path_safe(root, b"repo/r.txt", write));
            for bad in [
                &b".git/config"[..],
                b"d/.GIT",
                b"d/../file",
                b"./file",
                b"d//f.txt",
                b"",
            ] {
                assert!(!path_safe(root, bad, write));
            }
        }
        assert!(path_safe(root, b"d/missing.txt", true));
        assert!(!path_safe(root, b"d/missing.txt", false));
        assert!(path_safe(root, b"new/deep/n.txt", true));
        assert!(!path_safe(root, b"new/deep/n.txt", false));
    }
}
