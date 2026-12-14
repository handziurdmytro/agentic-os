#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use aos_sandbox::{Confinement, Error, ExecRequest, LocalSandbox, Sandbox, SandboxId, SandboxSpec};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn spec(dir: &Path, network: bool) -> SandboxSpec {
    SandboxSpec {
        repo: dir.to_path_buf(),
        base_rev: None,
        confinement: Confinement::Bubblewrap {
            extra_ro_paths: Vec::new(),
        },
        network,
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

async fn setup(network: bool) -> Option<(tempfile::TempDir, LocalSandbox, SandboxId)> {
    let dir = tempfile::tempdir().unwrap();
    let sb = LocalSandbox::default();
    match sb.create(spec(dir.path(), network)).await {
        Ok(id) => Some((dir, sb, id)),
        Err(Error::Unavailable(reason)) => {
            eprintln!("skipping: bwrap unavailable: {reason}");
            None
        }
        Err(e) => panic!("create failed: {e:?}"),
    }
}

#[tokio::test]
async fn bwrap_cannot_write_outside_root() {
    let Some((_dir, sb, id)) = setup(false).await else {
        return;
    };
    let outside = tempfile::tempdir().unwrap();
    let target = outside.path().join("escaped.txt");
    let target = target.to_str().unwrap();
    let out = sb
        .exec(
            &id,
            req(
                &[
                    "sh",
                    "-c",
                    "mkdir -p \"$(dirname \"$1\")\"; echo x > \"$1\"",
                    "sh",
                    target,
                ],
                10,
            ),
        )
        .await
        .unwrap();
    assert!(!out.timed_out, "{out:?}");
    let entries: Vec<_> = std::fs::read_dir(outside.path()).unwrap().collect();
    assert!(entries.is_empty(), "host dir was written: {entries:?}");
}

#[tokio::test]
async fn bwrap_has_no_network() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let script = format!("exec 3<>/dev/tcp/127.0.0.1/{port}");
    let connect = req(&["bash", "-c", &script], 10);

    let Some((_dir, sb, id)) = setup(true).await else {
        return;
    };
    let out = sb.exec(&id, connect.clone()).await.unwrap();
    assert_eq!(
        out.exit_code,
        Some(0),
        "control with network failed: {out:?}"
    );

    let Some((_dir, sb, id)) = setup(false).await else {
        return;
    };
    let out = sb.exec(&id, connect).await.unwrap();
    assert!(!out.timed_out, "{out:?}");
    assert_ne!(out.exit_code, Some(0), "{out:?}");
    drop(listener);
}

#[tokio::test]
async fn bwrap_cannot_see_home() {
    let real_home = PathBuf::from(std::env::var_os("HOME").expect("HOME is set"));
    let Some((dir, sb, id)) = setup(false).await else {
        return;
    };
    let root = dir.path().canonicalize().unwrap();
    assert!(
        !root.starts_with(&real_home),
        "temp root {} is under HOME; the test would see the bind skeleton",
        root.display()
    );
    let out = sb
        .exec(
            &id,
            req(
                &["sh", "-c", "ls \"$1\"", "sh", real_home.to_str().unwrap()],
                10,
            ),
        )
        .await
        .unwrap();
    assert!(!out.timed_out, "{out:?}");
    assert_ne!(out.exit_code, Some(0), "home is visible: {out:?}");
    assert!(out.stdout.is_empty(), "home listing leaked: {out:?}");
}

#[tokio::test]
async fn bwrap_writes_inside_root_persist() {
    let Some((dir, sb, id)) = setup(false).await else {
        return;
    };
    let out = sb
        .exec(
            &id,
            req(
                &[
                    "sh",
                    "-c",
                    "mkdir -p sub && echo hello > sub/out.txt && pwd",
                ],
                10,
            ),
        )
        .await
        .unwrap();
    assert_eq!(out.exit_code, Some(0), "{out:?}");
    let root = dir.path().canonicalize().unwrap();
    assert_eq!(out.stdout.trim(), root.to_str().unwrap());
    let written = std::fs::read_to_string(dir.path().join("sub/out.txt")).unwrap();
    assert_eq!(written, "hello\n");
}

#[tokio::test]
async fn missing_bwrap_is_unavailable_not_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("no-such-bwrap");
    let sb = LocalSandbox::default().with_bwrap_program(&missing);
    let err = sb.create(spec(dir.path(), false)).await.unwrap_err();
    assert!(matches!(err, Error::Unavailable(_)), "{err:?}");
}

#[tokio::test]
async fn bwrap_rejects_binding_slash_or_home() {
    let sb = LocalSandbox::default();
    let err = sb.create(spec(Path::new("/"), false)).await.unwrap_err();
    assert!(matches!(err, Error::InvalidRequest(_)), "{err:?}");

    let dir = tempfile::tempdir().unwrap();
    let home = PathBuf::from(std::env::var_os("HOME").expect("HOME is set"));
    for extra in [PathBuf::from("/"), home, PathBuf::from("relative/path")] {
        let mut s = spec(dir.path(), false);
        s.confinement = Confinement::Bubblewrap {
            extra_ro_paths: vec![extra.clone()],
        };
        let err = sb.create(s).await.unwrap_err();
        assert!(
            matches!(err, Error::InvalidRequest(_)),
            "{extra:?}: {err:?}"
        );
    }
}

#[tokio::test]
async fn bwrap_env_is_allowlisted_and_home_is_root() {
    let Some((dir, sb, id)) = setup(false).await else {
        return;
    };
    let out = sb.exec(&id, req(&["env"], 10)).await.unwrap();
    assert_eq!(out.exit_code, Some(0), "{out:?}");
    let mut vars: Vec<(&str, &str)> = out
        .stdout
        .lines()
        .filter_map(|l| l.split_once('='))
        .collect();
    vars.sort_unstable();
    let names: Vec<&str> = vars.iter().map(|(k, _)| *k).collect();
    assert_eq!(names, vec!["HOME", "LANG", "PATH", "PWD", "TERM"]);
    let root = dir.path().canonicalize().unwrap();
    let root = root.to_str().unwrap();
    assert_eq!(vars[0].1, root);
    assert_eq!(vars[3].1, root);
}

#[tokio::test]
async fn bwrap_timeout_kills_inner_processes() {
    let Some((dir, sb, id)) = setup(false).await else {
        return;
    };
    let start = Instant::now();
    let out = sb
        .exec(
            &id,
            req(&["sh", "-c", "(sleep 3; touch late) & sleep 30"], 1),
        )
        .await
        .unwrap();
    assert!(out.timed_out, "{out:?}");
    assert_eq!(out.exit_code, None);
    assert!(start.elapsed() < Duration::from_secs(10));
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert!(
        !dir.path().join("late").exists(),
        "background child survived the timeout"
    );
}

#[tokio::test]
async fn bwrap_cargo_registry_is_visible_read_only() {
    let cargo = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(cargo.path().join("registry")).unwrap();
    std::fs::write(cargo.path().join("registry/marker"), "m").unwrap();
    std::fs::write(cargo.path().join("credentials.toml"), "secret").unwrap();
    let dir = tempfile::tempdir().unwrap();
    let sb = LocalSandbox::default().with_cargo_home(Some(cargo.path().to_path_buf()));
    let id = match sb.create(spec(dir.path(), false)).await {
        Ok(id) => id,
        Err(Error::Unavailable(reason)) => {
            eprintln!("skipping: bwrap unavailable: {reason}");
            return;
        }
        Err(e) => panic!("create failed: {e:?}"),
    };
    let script = "cat /tmp/cargo-home/registry/marker; echo; echo $CARGO_HOME; \
                  echo $CARGO_NET_OFFLINE; touch /tmp/cargo-home/registry/new 2>/dev/null \
                  && echo writable; test -e /tmp/cargo-home/credentials.toml && echo leaked; true";
    let out = sb.exec(&id, req(&["sh", "-c", script], 10)).await.unwrap();
    assert_eq!(out.exit_code, Some(0), "{out:?}");
    let lines: Vec<&str> = out.stdout.lines().collect();
    assert_eq!(lines, vec!["m", "/tmp/cargo-home", "true"], "{out:?}");
    assert!(!cargo.path().join("registry/new").exists());
}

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

#[tokio::test]
async fn bwrap_git_works_in_an_external_linked_worktree() {
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q"]);
    std::fs::write(repo.path().join("f.txt"), "base\n").unwrap();
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-q", "-m", "base"]);
    let outside = tempfile::tempdir().unwrap();
    let wt = outside.path().join("wt");
    git(
        repo.path(),
        &["worktree", "add", "-q", "--detach", wt.to_str().unwrap()],
    );
    std::fs::write(wt.join("f.txt"), "changed\n").unwrap();
    let sb = LocalSandbox::default();
    let id = match sb.create(spec(&wt, false)).await {
        Ok(id) => id,
        Err(Error::Unavailable(reason)) => {
            eprintln!("skipping: bwrap unavailable: {reason}");
            return;
        }
        Err(e) => panic!("create failed: {e:?}"),
    };
    let script = "git status --short && git diff --no-color";
    let out = sb.exec(&id, req(&["sh", "-c", script], 30)).await.unwrap();
    assert_eq!(out.exit_code, Some(0), "{out:?}");
    assert!(out.stdout.contains(" M f.txt"), "{out:?}");
    assert!(out.stdout.contains("+changed"), "{out:?}");
}
