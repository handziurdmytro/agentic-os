#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use aos_sandbox::{ChangeKind, Error, FileChange, GitCheckpoints};
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

struct Fixture {
    state: tempfile::TempDir,
    work: tempfile::TempDir,
    cp: GitCheckpoints,
}

fn fixture() -> Fixture {
    let state = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let cp = GitCheckpoints::open(state.path(), work.path()).unwrap();
    Fixture { state, work, cp }
}

impl Fixture {
    fn w(&self, rel: &str) -> PathBuf {
        self.work.path().join(rel)
    }

    fn put(&self, rel: &str, body: &str) {
        let p = self.w(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
    }

    fn shadow(&self) -> PathBuf {
        let dir = self.state.path().join("checkpoints");
        let entries: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(entries.len(), 1);
        entries[0].clone()
    }

    fn tree_paths(&self, commit: &str) -> Vec<String> {
        let out = Command::new("git")
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .arg("--git-dir")
            .arg(self.shadow())
            .args(["ls-tree", "-r", "--name-only", commit])
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    }
}

fn snapshot_of(dir: &Path) -> BTreeMap<String, String> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, String>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            let rel = p.strip_prefix(root).unwrap().to_string_lossy().into_owned();
            let m = std::fs::symlink_metadata(&p).unwrap();
            if m.file_type().is_symlink() {
                let t = std::fs::read_link(&p).unwrap();
                out.insert(rel, format!("link:{}", t.display()));
            } else if m.is_dir() {
                out.insert(rel, "dir".to_owned());
                walk(root, &p, out);
            } else {
                let body = std::fs::read(&p).unwrap();
                let exec = if m.permissions().mode() & 0o100 == 0 {
                    "-"
                } else {
                    "x"
                };
                out.insert(rel, format!("{exec}:{}", String::from_utf8_lossy(&body)));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}

fn files_of(dir: &Path) -> BTreeMap<String, String> {
    snapshot_of(dir)
        .into_iter()
        .filter(|(_, v)| v != "dir")
        .collect()
}

fn git_in(dir: &Path, args: &[&str]) {
    let st = Command::new("git")
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@t")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@t")
        .current_dir(dir)
        .args(["-c", "core.hooksPath=/dev/null"])
        .args(args)
        .status()
        .unwrap();
    assert!(st.success());
}

fn init_repo_with_commit(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("inner.txt"), "inner\n").unwrap();
    git_in(dir, &["init", "-q"]);
    git_in(dir, &["add", "-A"]);
    git_in(dir, &["commit", "-q", "-m", "x"]);
}

fn kinds(changes: &[FileChange]) -> BTreeMap<String, ChangeKind> {
    changes
        .iter()
        .map(|c| (c.path.clone(), c.kind.clone()))
        .collect()
}

#[tokio::test]
async fn snapshot_restore_round_trip() {
    let f = fixture();
    f.put("a.txt", "one\n");
    f.put("d/b.txt", "two\n");
    f.put("gone.txt", "three\n");
    f.put("run.sh", "#!/bin/sh\n");
    std::fs::set_permissions(f.w("run.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::os::unix::fs::symlink("a.txt", f.w("link")).unwrap();
    let s1 = f.cp.snapshot().await.unwrap();
    let before = files_of(f.work.path());

    f.put("a.txt", "changed\n");
    f.put("d/new.txt", "new\n");
    std::fs::remove_file(f.w("gone.txt")).unwrap();
    std::fs::set_permissions(f.w("run.sh"), std::fs::Permissions::from_mode(0o644)).unwrap();
    std::fs::remove_file(f.w("link")).unwrap();
    std::os::unix::fs::symlink("d/b.txt", f.w("link")).unwrap();
    let s2 = f.cp.snapshot().await.unwrap();
    assert_ne!(s1, s2);
    let after = files_of(f.work.path());

    let out = f.cp.restore(&s1).await.unwrap();
    assert_eq!(files_of(f.work.path()), before);
    assert!(out.changes.iter().all(|c| c.kind != ChangeKind::Conflict));

    f.cp.restore(&s2).await.unwrap();
    assert_eq!(files_of(f.work.path()), after);
}

#[tokio::test]
async fn unseen_file_survives_restore() {
    let f = fixture();
    f.put("a.txt", "one\n");
    let s1 = f.cp.snapshot().await.unwrap();
    f.put("b.txt", "seen\n");
    f.cp.snapshot().await.unwrap();
    f.put("unseen.txt", "never snapshotted\n");
    f.put("fresh/deep.txt", "also unseen\n");

    let plan = f.cp.plan_restore(&s1).await.unwrap();
    assert_eq!(kinds(&plan).get("b.txt"), Some(&ChangeKind::Deleted));
    assert!(plan.iter().all(|c| !c.path.contains("unseen")));
    assert!(plan.iter().all(|c| !c.path.starts_with("fresh")));

    f.cp.restore(&s1).await.unwrap();
    assert!(!f.w("b.txt").exists());
    assert_eq!(
        std::fs::read_to_string(f.w("unseen.txt")).unwrap(),
        "never snapshotted\n"
    );
    assert_eq!(
        std::fs::read_to_string(f.w("fresh/deep.txt")).unwrap(),
        "also unseen\n"
    );
}

#[tokio::test]
async fn gitignored_files_untouched() {
    let f = fixture();
    f.put(".gitignore", "*.log\nbuild/\n");
    f.put("a.txt", "one\n");
    f.put("x.log", "log one\n");
    f.put("build/out.bin", "bin one\n");
    f.put("late.txt", "late one\n");
    let s1 = f.cp.snapshot().await.unwrap();

    f.put("a.txt", "two\n");
    f.put("x.log", "log two\n");
    f.put("build/out.bin", "bin two\n");
    f.put(".gitignore", "*.log\nbuild/\nlate.txt\n");
    f.put("late.txt", "late two\n");
    let s2 = f.cp.snapshot().await.unwrap();

    for s in [&s1, &s2] {
        let paths = f.tree_paths(s);
        assert!(paths.iter().all(|p| !p.ends_with(".log")), "{paths:?}");
        assert!(paths.iter().all(|p| !p.starts_with("build")), "{paths:?}");
    }
    assert!(f.tree_paths(&s1).contains(&"late.txt".to_owned()));
    assert!(!f.tree_paths(&s2).contains(&"late.txt".to_owned()));

    f.put("x.log", "log three\n");
    f.put("build/out.bin", "bin three\n");
    let out = f.cp.restore(&s1).await.unwrap();
    assert_eq!(std::fs::read_to_string(f.w("a.txt")).unwrap(), "one\n");
    assert_eq!(
        std::fs::read_to_string(f.w("x.log")).unwrap(),
        "log three\n"
    );
    assert_eq!(
        std::fs::read_to_string(f.w("build/out.bin")).unwrap(),
        "bin three\n"
    );
    assert_eq!(
        std::fs::read_to_string(f.w("late.txt")).unwrap(),
        "late two\n"
    );
    assert_eq!(
        kinds(&out.changes).get("late.txt"),
        Some(&ChangeKind::Conflict)
    );
}

#[tokio::test]
async fn nested_git_repo_untouched() {
    let f = fixture();
    f.put("a.txt", "one\n");
    init_repo_with_commit(&f.w("nested"));
    std::fs::create_dir_all(f.w("bare/.git")).unwrap();
    f.put("bare/loose.txt", "loose\n");
    f.put("later/f.txt", "before\n");
    let nested_before = snapshot_of(&f.w("nested"));
    let bare_before = snapshot_of(&f.w("bare"));
    let s1 = f.cp.snapshot().await.unwrap();

    f.put("a.txt", "two\n");
    init_repo_with_commit(&f.w("later"));
    f.put("later/f.txt", "after\n");
    f.put("nested/inner.txt", "edited inside nested\n");
    let nested_edited = snapshot_of(&f.w("nested"));
    let later_before = snapshot_of(&f.w("later"));
    let s2 = f.cp.snapshot().await.unwrap();

    for s in [&s1, &s2] {
        let paths = f.tree_paths(s);
        assert!(
            paths
                .iter()
                .all(|p| !p.starts_with("nested") && !p.starts_with("bare")),
            "{paths:?}"
        );
    }
    assert!(!f.tree_paths(&s2).iter().any(|p| p.starts_with("later")));
    assert_ne!(nested_before, nested_edited);

    let out = f.cp.restore(&s1).await.unwrap();
    assert_eq!(std::fs::read_to_string(f.w("a.txt")).unwrap(), "one\n");
    assert_eq!(snapshot_of(&f.w("nested")), nested_edited);
    assert_eq!(snapshot_of(&f.w("bare")), bare_before);
    assert_eq!(snapshot_of(&f.w("later")), later_before);
    assert_eq!(
        kinds(&out.changes).get("later/f.txt"),
        Some(&ChangeKind::Conflict)
    );
}

#[tokio::test]
async fn workdir_git_dir_untouched() {
    let f = fixture();
    init_repo_with_commit(f.work.path());
    f.put("a.txt", "one\n");
    let git_before = snapshot_of(&f.w(".git"));
    let s1 = f.cp.snapshot().await.unwrap();
    f.put("a.txt", "two\n");
    let s2 = f.cp.snapshot().await.unwrap();
    for s in [&s1, &s2] {
        assert!(f.tree_paths(s).iter().all(|p| !p.contains(".git/")));
        assert!(f.tree_paths(s).contains(&"inner.txt".to_owned()));
    }
    f.cp.restore(&s1).await.unwrap();
    assert_eq!(std::fs::read_to_string(f.w("a.txt")).unwrap(), "one\n");
    assert_eq!(snapshot_of(&f.w(".git")), git_before);
}

#[tokio::test]
async fn symlink_not_followed() {
    let f = fixture();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("f.txt"), "outside\n").unwrap();
    f.put("d/f.txt", "inside\n");
    f.put("d/g.txt", "inside g\n");
    let s1 = f.cp.snapshot().await.unwrap();

    std::fs::remove_dir_all(f.w("d")).unwrap();
    std::os::unix::fs::symlink(outside.path(), f.w("d")).unwrap();
    let outside_before = snapshot_of(outside.path());

    let plan = f.cp.plan_restore(&s1).await.unwrap();
    let out = f.cp.restore(&s1).await.unwrap();
    for changes in [&plan, &out.changes] {
        let k = kinds(changes);
        assert_eq!(k.get("d/f.txt"), Some(&ChangeKind::Conflict));
        assert_eq!(k.get("d/g.txt"), Some(&ChangeKind::Conflict));
    }
    assert_eq!(snapshot_of(outside.path()), outside_before);
    assert!(
        std::fs::symlink_metadata(f.w("d"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

#[tokio::test]
async fn hooks_never_run() {
    let f = fixture();
    let marks = tempfile::tempdir().unwrap();
    let hooks = f.shadow().join("hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    for name in ["pre-commit", "post-commit", "reference-transaction"] {
        let p = hooks.join(name);
        let mark = marks.path().join(name);
        std::fs::write(
            &p,
            format!("#!/bin/sh\ntouch '{}'\ncat >/dev/null\n", mark.display()),
        )
        .unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let control = Command::new(hooks.join("post-commit")).status().unwrap();
    assert!(control.success());
    assert!(marks.path().join("post-commit").exists());
    std::fs::remove_file(marks.path().join("post-commit")).unwrap();

    f.put("a.txt", "one\n");
    let s1 = f.cp.snapshot().await.unwrap();
    f.put("a.txt", "two\n");
    let s2 = f.cp.snapshot().await.unwrap();
    f.cp.diff_stat(&s1, &s2).await.unwrap();
    f.cp.plan_restore(&s1).await.unwrap();
    f.cp.restore(&s1).await.unwrap();
    assert_eq!(std::fs::read_dir(marks.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn plan_matches_restore() {
    let f = fixture();
    f.put("keep.txt", "keep\n");
    f.put("mod.txt", "a\nb\n");
    f.put("del.txt", "gone soon\n");
    let s1 = f.cp.snapshot().await.unwrap();
    f.put("mod.txt", "a\nc\n");
    std::fs::remove_file(f.w("del.txt")).unwrap();
    f.put("added.txt", "added\n");
    f.cp.snapshot().await.unwrap();
    f.put("unseen.txt", "unseen\n");

    let plan = f.cp.plan_restore(&s1).await.unwrap();
    let out = f.cp.restore(&s1).await.unwrap();
    assert_eq!(plan, out.changes);
    let k = kinds(&plan);
    assert_eq!(k.get("mod.txt"), Some(&ChangeKind::Modified));
    assert_eq!(k.get("del.txt"), Some(&ChangeKind::Added));
    assert_eq!(k.get("added.txt"), Some(&ChangeKind::Deleted));
    assert_eq!(k.len(), 3);
    assert!(f.cp.plan_restore(&s1).await.unwrap().is_empty());
}

#[tokio::test]
async fn undo_returns_pre_restore_state() {
    let f = fixture();
    f.put("a.txt", "one\n");
    f.put("b.txt", "bee\n");
    let s1 = f.cp.snapshot().await.unwrap();
    f.put("a.txt", "two\n");
    std::fs::remove_file(f.w("b.txt")).unwrap();
    f.put("c.txt", "sea\n");
    f.cp.snapshot().await.unwrap();
    f.put("a.txt", "three, not snapshotted\n");
    f.put("u.txt", "unseen\n");
    let before = files_of(f.work.path());

    let out = f.cp.restore(&s1).await.unwrap();
    assert_eq!(std::fs::read_to_string(f.w("a.txt")).unwrap(), "one\n");
    assert!(f.w("b.txt").exists());
    assert!(!f.w("c.txt").exists());
    assert_ne!(out.undo, s1);

    f.cp.restore(&out.undo).await.unwrap();
    assert_eq!(files_of(f.work.path()), before);
}

#[tokio::test]
async fn rejects_non_hex_commit() {
    let f = fixture();
    f.put("a.txt", "one\n");
    let good = f.cp.snapshot().await.unwrap();
    let state_before = snapshot_of(f.state.path());
    let work_before = snapshot_of(f.work.path());
    let bad = [
        "--upload-pack=x".to_owned(),
        "HEAD".to_owned(),
        "refs/aos/head".to_owned(),
        good.to_uppercase(),
        format!("{good}0"),
        good[..39].to_owned(),
        format!("{}g", &good[..39]),
        String::new(),
    ];
    for b in &bad {
        assert!(
            matches!(f.cp.restore(b).await, Err(Error::InvalidRequest(_))),
            "{b}"
        );
        assert!(
            matches!(f.cp.plan_restore(b).await, Err(Error::InvalidRequest(_))),
            "{b}"
        );
        assert!(
            matches!(
                f.cp.diff_stat(b, &good).await,
                Err(Error::InvalidRequest(_))
            ),
            "{b}"
        );
        assert!(
            matches!(
                f.cp.diff_stat(&good, b).await,
                Err(Error::InvalidRequest(_))
            ),
            "{b}"
        );
    }
    assert_eq!(snapshot_of(f.state.path()), state_before);
    assert_eq!(snapshot_of(f.work.path()), work_before);
}

#[tokio::test]
async fn state_dir_inside_workdir_refused() {
    let work = tempfile::tempdir().unwrap();
    let before = snapshot_of(work.path());
    let inside = work.path().join("state");
    let dotted = work.path().join("sub").join("..").join("state2");
    let elsewhere = tempfile::tempdir().unwrap();
    let link = elsewhere.path().join("link");
    std::os::unix::fs::symlink(work.path(), &link).unwrap();
    let dangling = elsewhere.path().join("dangling");
    std::os::unix::fs::symlink(work.path().join("missing"), &dangling).unwrap();
    for state in [
        work.path().to_path_buf(),
        inside,
        dotted,
        link.join("state"),
        dangling.join("state"),
    ] {
        assert!(
            matches!(
                GitCheckpoints::open(&state, work.path()),
                Err(Error::InvalidRequest(_))
            ),
            "{}",
            state.display()
        );
    }
    assert_eq!(snapshot_of(work.path()), before);
}

#[tokio::test]
async fn diff_stat_lists_changes() {
    let f = fixture();
    f.put("a.txt", "1\n2\n3\n");
    f.put("b.txt", "x\ny\n");
    f.put("c.txt", "same\n");
    let s1 = f.cp.snapshot().await.unwrap();
    f.put("a.txt", "1\nTWO\n3\n");
    std::fs::remove_file(f.w("b.txt")).unwrap();
    f.put("d/e.txt", "p\nq\n");
    let s2 = f.cp.snapshot().await.unwrap();

    let change = |path: &str, kind, added, removed| FileChange {
        path: path.to_owned(),
        kind,
        added: Some(added),
        removed: Some(removed),
    };
    assert_eq!(
        f.cp.diff_stat(&s1, &s2).await.unwrap(),
        vec![
            change("a.txt", ChangeKind::Modified, 1, 1),
            change("b.txt", ChangeKind::Deleted, 0, 2),
            change("d/e.txt", ChangeKind::Added, 2, 0),
        ]
    );
    assert!(f.cp.diff_stat(&s2, &s2).await.unwrap().is_empty());
    let json = serde_json::to_string(&ChangeKind::Modified).unwrap();
    assert_eq!(json, "\"modified\"");
    let unknown: ChangeKind = serde_json::from_str("\"renamed\"").unwrap();
    assert_eq!(unknown, ChangeKind::Unknown);
}
