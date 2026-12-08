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

/// A killed-but-unreaped zombie still has /proc; the check treats state Z as gone.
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

#[tokio::test]
async fn worktree_spec_unsupported() {
    let dir = tempfile::tempdir().unwrap();
    let sb = LocalSandbox::default();
    let mut s = spec(dir.path());
    s.base_rev = Some("HEAD".to_owned());
    assert!(matches!(
        sb.create(s).await.unwrap_err(),
        Error::Unsupported("git worktree sandboxes")
    ));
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
