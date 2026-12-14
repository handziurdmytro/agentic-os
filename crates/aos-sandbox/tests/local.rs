#![allow(clippy::unwrap_used, clippy::expect_used)]

use aos_sandbox::{Confinement, Error, ExecRequest, LocalSandbox, Sandbox, SandboxId, SandboxSpec};
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn spec(dir: &std::path::Path) -> SandboxSpec {
    SandboxSpec {
        repo: dir.to_path_buf(),
        base_rev: None,
        confinement: Confinement::None,
        network: true,
        max_memory_bytes: None,
        worktree: None,
    }
}

fn req(argv: &[&str], timeout_secs: u64) -> ExecRequest {
    ExecRequest {
        argv: argv.iter().map(|s| (*s).to_owned()).collect(),
        cwd: PathBuf::new(),
        timeout_secs,
    }
}

async fn setup() -> (tempfile::TempDir, LocalSandbox, SandboxId) {
    let dir = tempfile::tempdir().unwrap();
    let sb = LocalSandbox::default();
    let id = sb.create(spec(dir.path())).await.unwrap();
    (dir, sb, id)
}

#[tokio::test]
async fn exec_runs_in_root() {
    let (dir, sb, id) = setup().await;
    let out = sb.exec(&id, req(&["pwd"], 10)).await.unwrap();
    let root = dir.path().canonicalize().unwrap();
    assert_eq!(out.exit_code, Some(0));
    assert_eq!(out.stdout.trim(), root.to_str().unwrap());
}

#[tokio::test]
async fn exec_env_is_allowlisted() {
    let (_dir, sb, id) = setup().await;
    let out = sb.exec(&id, req(&["env"], 10)).await.unwrap();
    let mut names: Vec<&str> = out
        .stdout
        .lines()
        .filter_map(|l| l.split_once('=').map(|(k, _)| k))
        .collect();
    names.sort_unstable();
    assert_eq!(names, vec!["HOME", "LANG", "PATH", "TERM"]);
}

#[tokio::test]
async fn exec_timeout_kills_process_group() {
    let (dir, sb, id) = setup().await;
    let start = Instant::now();
    let out = sb
        .exec(
            &id,
            req(&["bash", "-c", "sleep 30 & echo $! > bg.pid; sleep 30"], 1),
        )
        .await
        .unwrap();
    assert!(out.timed_out);
    assert_eq!(out.exit_code, None);
    assert!(start.elapsed() < Duration::from_secs(10));
    let pid = std::fs::read_to_string(dir.path().join("bg.pid"))
        .unwrap()
        .trim()
        .to_owned();
    let proc = PathBuf::from(format!("/proc/{pid}"));
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let gone = match std::fs::read_to_string(proc.join("stat")) {
            Err(_) => true,
            Ok(s) => s.rsplit_once(") ").is_some_and(|(_, r)| r.starts_with('Z')),
        };
        if gone {
            break;
        }
        assert!(Instant::now() < deadline, "background process survived");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn exec_output_is_capped() {
    let (_dir, sb, id) = setup().await;
    let out = sb
        .exec(
            &id,
            req(&["bash", "-c", "head -c 200000 /dev/zero | tr '\\0' a"], 10),
        )
        .await
        .unwrap();
    assert!(out.stdout.contains("[truncated 134464 bytes]"));
    assert!(out.stdout.len() < 70_000);
}

#[tokio::test]
async fn cwd_outside_root_rejected() {
    let (_dir, sb, id) = setup().await;
    for cwd in ["..", "a/../..", "/"] {
        let mut r = req(&["pwd"], 10);
        r.cwd = PathBuf::from(cwd);
        let err = sb.exec(&id, r).await.unwrap_err();
        assert!(matches!(err, Error::InvalidRequest(_)), "{cwd}: {err:?}");
    }
}

#[tokio::test]
async fn destroy_is_idempotent_and_keeps_dir() {
    let (dir, sb, id) = setup().await;
    std::fs::write(dir.path().join("keep.txt"), "x").unwrap();
    sb.destroy(&id).await.unwrap();
    sb.destroy(&id).await.unwrap();
    assert!(dir.path().join("keep.txt").exists());
    let err = sb.exec(&id, req(&["pwd"], 10)).await.unwrap_err();
    assert!(matches!(err, Error::NotFound(_)));
}

fn git(dir: &std::path::Path, args: &[&str]) -> String {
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
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn repo_with_commit() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q"]);
    std::fs::write(dir.path().join("f.txt"), "base\n").unwrap();
    git(dir.path(), &["add", "-A"]);
    git(dir.path(), &["commit", "-q", "-m", "base"]);
    let rev = git(dir.path(), &["rev-parse", "HEAD"]);
    (dir, rev)
}

fn worktree_spec(repo: &std::path::Path, rev: &str, path: &std::path::Path) -> SandboxSpec {
    let mut s = spec(repo);
    s.base_rev = Some(rev.to_owned());
    s.worktree = Some(path.to_path_buf());
    s
}

#[tokio::test]
async fn worktree_needs_a_full_commit_id_and_a_path_outside_the_repo() {
    let (repo, rev) = repo_with_commit();
    let state = tempfile::tempdir().unwrap();
    let sb = LocalSandbox::default();
    let head = worktree_spec(repo.path(), "HEAD", &state.path().join("w"));
    assert!(matches!(
        sb.create(head).await.unwrap_err(),
        Error::InvalidRequest(_)
    ));
    let mut no_path = worktree_spec(repo.path(), &rev, &state.path().join("w"));
    no_path.worktree = None;
    assert!(matches!(
        sb.create(no_path).await.unwrap_err(),
        Error::InvalidRequest(_)
    ));
    let inside = worktree_spec(repo.path(), &rev, &repo.path().join("wt"));
    assert!(matches!(
        sb.create(inside).await.unwrap_err(),
        Error::InvalidRequest(_)
    ));
    assert!(!repo.path().join("wt").exists());
}

#[tokio::test]
async fn worktree_sandbox_runs_at_the_commit_and_destroy_is_idempotent() {
    let (repo, rev) = repo_with_commit();
    std::fs::write(repo.path().join("f.txt"), "dirty\n").unwrap();
    let state = tempfile::tempdir().unwrap();
    let path = state.path().join("req").join("a-1");
    let sb = LocalSandbox::default();
    let id = sb
        .create(worktree_spec(repo.path(), &rev, &path))
        .await
        .unwrap();
    let out = sb.exec(&id, req(&["cat", "f.txt"], 10)).await.unwrap();
    assert_eq!(out.stdout, "base\n");
    let pwd = sb.exec(&id, req(&["pwd"], 10)).await.unwrap();
    assert_eq!(
        pwd.stdout.trim(),
        path.canonicalize().unwrap().to_str().unwrap()
    );
    sb.exec(&id, req(&["sh", "-c", "echo new > g.txt"], 10))
        .await
        .unwrap();
    assert!(!repo.path().join("g.txt").exists());
    assert_eq!(
        std::fs::read_to_string(repo.path().join("f.txt")).unwrap(),
        "dirty\n"
    );
    sb.destroy(&id).await.unwrap();
    assert!(!path.exists());
    assert_eq!(git(repo.path(), &["worktree", "list"]).lines().count(), 1);
    sb.destroy(&id).await.unwrap();
    assert!(matches!(
        sb.exec(&id, req(&["pwd"], 10)).await.unwrap_err(),
        Error::NotFound(_)
    ));
}

#[tokio::test]
async fn worktree_create_replaces_a_leftover_dir() {
    let (repo, rev) = repo_with_commit();
    let state = tempfile::tempdir().unwrap();
    let path = state.path().join("a-1");
    std::fs::create_dir_all(path.join("junk")).unwrap();
    let sb = LocalSandbox::default();
    let id = sb
        .create(worktree_spec(repo.path(), &rev, &path))
        .await
        .unwrap();
    assert!(path.join("f.txt").is_file());
    assert!(!path.join("junk").exists());
    sb.destroy(&id).await.unwrap();
    assert!(!path.exists());
}

#[tokio::test]
async fn exec_env_gets_cargo_home_when_configured() {
    let dir = tempfile::tempdir().unwrap();
    let cargo = tempfile::tempdir().unwrap();
    let sb = LocalSandbox::default().with_cargo_home(Some(cargo.path().to_path_buf()));
    let id = sb.create(spec(dir.path())).await.unwrap();
    let out = sb.exec(&id, req(&["env"], 10)).await.unwrap();
    let mut vars: Vec<(&str, &str)> = out
        .stdout
        .lines()
        .filter_map(|l| l.split_once('='))
        .collect();
    vars.sort_unstable();
    let names: Vec<&str> = vars.iter().map(|(k, _)| *k).collect();
    assert_eq!(names, vec!["CARGO_HOME", "HOME", "LANG", "PATH", "TERM"]);
    let expected = cargo.path().canonicalize().unwrap();
    assert_eq!(vars[0].1, expected.to_str().unwrap());
}

#[tokio::test]
async fn exec_env_passthrough_reaches_the_child() {
    let dir = tempfile::tempdir().unwrap();
    let sb = LocalSandbox::default()
        .with_env(vec![("CARGO_BUILD_JOBS".to_owned(), "2".to_owned())])
        .unwrap();
    let id = sb.create(spec(dir.path())).await.unwrap();
    let out = sb.exec(&id, req(&["env"], 10)).await.unwrap();
    let mut names: Vec<&str> = out
        .stdout
        .lines()
        .filter_map(|l| l.split_once('=').map(|(k, _)| k))
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        vec!["CARGO_BUILD_JOBS", "HOME", "LANG", "PATH", "TERM"]
    );
    assert!(out.stdout.lines().any(|l| l == "CARGO_BUILD_JOBS=2"));
}

#[test]
fn env_passthrough_refuses_secret_reserved_and_malformed_names() {
    for name in [
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_BASE_URL",
        "JEV_API_KEY",
        "JEV_URL",
        "AOS_GATEWAY_KEY",
        "AOS_GATEWAY_URL",
        "GITHUB_TOKEN",
        "my_secret",
        "DB_PASSWORD",
        "SSH_KEYFILE",
    ] {
        let refused = LocalSandbox::default().with_env(vec![(name.to_owned(), "x".to_owned())]);
        assert!(
            matches!(refused, Err(Error::InvalidRequest(ref m)) if m.contains("secret")),
            "{name}"
        );
        assert!(aos_sandbox::is_secret_env_name(name), "{name}");
    }
    for name in ["PATH", "HOME", "CARGO_HOME", "", "1X", "A-B", "A=B"] {
        assert!(
            LocalSandbox::default()
                .with_env(vec![(name.to_owned(), "x".to_owned())])
                .is_err(),
            "{name}"
        );
    }
    assert!(aos_sandbox::check_env("RUSTFLAGS", "-D warnings").is_ok());
    assert!(aos_sandbox::check_env("X", "a\0b").is_err());
    assert!(!aos_sandbox::is_secret_env_name("CARGO_BUILD_JOBS"));
}
