//! Bubblewrap confinement: the argv profile that wraps every command of a `Bubblewrap` sandbox,
//! and the probe that `create` runs before any command. Policy: kb ADR-0014 (no unconfined
//! fallback; the user's home and `/` are never bound; network only when the spec asks for it).

use crate::{Error, Result};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

/// PATH inside and around the sandbox; also used to resolve the bwrap program itself.
pub(crate) const CHILD_PATH: &str = "/usr/local/bin:/usr/bin:/bin";
/// System directories bound read-only when present (merged-usr hosts make some of them symlinks
/// into /usr; the bind follows the link, so the dynamic loader under /lib64 resolves).
const SYSTEM_RO_TRY: [&str; 5] = ["/etc", "/bin", "/sbin", "/lib", "/lib64"];
/// Upper bound on the probe's wall-clock time; a slower host fails closed.
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
/// Longest probe stderr carried into an `Unavailable` reason.
const PROBE_REASON_CAP: usize = 512;

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// Builds the full bwrap command line for one command. Pure.
///
/// Contract: only `root` is bound read-write; `/usr`, the system dirs and `extra_ro` are
/// read-only; the environment is exactly PATH, HOME=`root`, LANG, TERM; all namespaces are
/// unshared and the network is shared only when `network` is true. An `extra_ro` entry equal to
/// `/` is dropped, so `/` is never bound as a whole. Callers pass absolute, UTF-8 paths
/// (`LocalSandbox::create` checks this) and `cwd` inside `root`.
pub(crate) fn bwrap_argv(
    program: &Path,
    root: &Path,
    cwd: &Path,
    network: bool,
    extra_ro: &[PathBuf],
    inner: &[String],
) -> Vec<String> {
    let mut a: Vec<String> = vec![
        s(program),
        "--die-with-parent".into(),
        "--new-session".into(),
        "--unshare-all".into(),
    ];
    if network {
        a.push("--share-net".into());
    }
    a.push("--clearenv".into());
    for (k, v) in [
        ("PATH", CHILD_PATH.to_owned()),
        ("HOME", s(root)),
        ("LANG", "C.UTF-8".to_owned()),
        ("TERM", "dumb".to_owned()),
    ] {
        a.extend(["--setenv".into(), k.into(), v]);
    }
    a.extend(["--ro-bind".into(), "/usr".into(), "/usr".into()]);
    for d in SYSTEM_RO_TRY {
        a.extend(["--ro-bind-try".into(), d.into(), d.into()]);
    }
    a.extend([
        "--proc".into(),
        "/proc".into(),
        "--dev".into(),
        "/dev".into(),
        "--tmpfs".into(),
        "/tmp".into(),
    ]);
    for p in extra_ro.iter().filter(|p| p.as_path() != Path::new("/")) {
        a.extend(["--ro-bind-try".into(), s(p), s(p)]);
    }
    a.extend(["--bind".into(), s(root), s(root)]);
    a.extend(["--chdir".into(), s(cwd), "--".into()]);
    a.extend(inner.iter().cloned());
    a
}

/// Checks that `program` can build a fully unshared sandbox on this host.
///
/// Runs `<program> --unshare-all --ro-bind /usr /usr` (plus the optional system dirs, without
/// which a merged-usr host cannot load `true`) `true`, waiting at most 5 s. Any failure (missing
/// program, non-zero exit, timeout) is `Error::Unavailable` naming the reason.
pub(crate) async fn probe(program: &Path) -> Result<()> {
    let mut cmd = Command::new(program);
    cmd.args(["--unshare-all", "--ro-bind", "/usr", "/usr"]);
    for d in SYSTEM_RO_TRY {
        cmd.args(["--ro-bind-try", d, d]);
    }
    cmd.arg("true")
        .env_clear()
        .env("PATH", CHILD_PATH)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let name = program.display();
    let child = cmd
        .spawn()
        .map_err(|e| Error::Unavailable(format!("cannot run {name}: {e}")))?;
    let output = tokio::time::timeout(PROBE_TIMEOUT, child.wait_with_output())
        .await
        .map_err(|_| Error::Unavailable(format!("{name} probe timed out after 5 s")))?
        .map_err(|e| Error::Unavailable(format!("{name} probe failed: {e}")))?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stderr: String = stderr.trim().chars().take(PROBE_REASON_CAP).collect();
    Err(Error::Unavailable(format!(
        "{name} probe exited with {}: {stderr}",
        output.status
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(network: bool, extra: &[&str]) -> Vec<String> {
        let extra: Vec<PathBuf> = extra.iter().map(PathBuf::from).collect();
        bwrap_argv(
            Path::new("bwrap"),
            Path::new("/tmp/work"),
            Path::new("/tmp/work/sub"),
            network,
            &extra,
            &["sh".to_owned(), "-c".to_owned(), "echo hi".to_owned()],
        )
    }

    /// (flag, src, dest) for every bind-like option in `a`.
    fn binds(a: &[String]) -> Vec<(String, String, String)> {
        a.windows(3)
            .filter(|w| w[0].ends_with("bind") || w[0].ends_with("bind-try"))
            .map(|w| (w[0].clone(), w[1].clone(), w[2].clone()))
            .collect()
    }

    fn pos(a: &[String], x: &str) -> usize {
        a.iter().position(|v| v == x).unwrap_or(usize::MAX)
    }

    #[test]
    fn argv_binds_root_rw_and_system_ro() {
        let a = argv(false, &["/opt/toolchain"]);
        let b = binds(&a);
        let rw: Vec<_> = b.iter().filter(|(f, _, _)| f == "--bind").collect();
        assert_eq!(rw.len(), 1, "{a:?}");
        assert_eq!(
            (rw[0].1.as_str(), rw[0].2.as_str()),
            ("/tmp/work", "/tmp/work")
        );
        assert!(b.contains(&("--ro-bind".into(), "/usr".into(), "/usr".into())));
        for d in ["/etc", "/bin", "/sbin", "/lib", "/lib64", "/opt/toolchain"] {
            assert!(
                b.contains(&("--ro-bind-try".into(), d.into(), d.into())),
                "{d} missing: {a:?}"
            );
        }
        let i = a
            .windows(2)
            .position(|w| w[0] == "--tmpfs" && w[1] == "/tmp");
        let i = i.unwrap_or(usize::MAX);
        assert!(
            i < pos(&a, "--bind"),
            "root bind must follow the /tmp tmpfs"
        );
        assert!(a.windows(2).any(|w| w[0] == "--proc" && w[1] == "/proc"));
        assert!(a.windows(2).any(|w| w[0] == "--dev" && w[1] == "/dev"));
        assert!(
            a.windows(2)
                .any(|w| w[0] == "--chdir" && w[1] == "/tmp/work/sub")
        );
        let sep = pos(&a, "--");
        assert_eq!(&a[sep + 1..], &["sh", "-c", "echo hi"]);
        assert_eq!(
            &a[..4],
            &[
                "bwrap",
                "--die-with-parent",
                "--new-session",
                "--unshare-all"
            ]
        );
    }

    #[test]
    fn argv_never_binds_home_or_slash() {
        let a = argv(true, &["/", "/opt/x"]);
        let home = std::env::var("HOME").unwrap_or_default();
        for (flag, src, dest) in binds(&a) {
            for p in [&src, &dest] {
                assert_ne!(p, "/", "{flag} binds /: {a:?}");
                assert!(!p.starts_with("/home"), "{flag} binds {p}");
                if !home.is_empty() {
                    assert_ne!(p, &home, "{flag} binds HOME");
                }
            }
        }
        let homes: Vec<_> = a
            .windows(3)
            .filter(|w| w[0] == "--setenv" && w[1] == "HOME")
            .map(|w| w[2].clone())
            .collect();
        assert_eq!(homes, vec!["/tmp/work".to_owned()]);
    }

    #[test]
    fn argv_unshares_net_unless_network() {
        let off = argv(false, &[]);
        assert!(off.contains(&"--unshare-all".to_owned()));
        assert!(!off.contains(&"--share-net".to_owned()));
        let on = argv(true, &[]);
        assert!(on.contains(&"--unshare-all".to_owned()));
        assert!(pos(&on, "--share-net") > pos(&on, "--unshare-all"));
        assert!(pos(&on, "--share-net") < pos(&on, "--"));
    }

    #[test]
    fn argv_clears_env() {
        let a = argv(false, &[]);
        let clear = pos(&a, "--clearenv");
        assert!(clear < pos(&a, "--"));
        let mut names: Vec<&str> = a
            .iter()
            .enumerate()
            .filter(|(_, v)| *v == "--setenv")
            .map(|(i, _)| {
                assert!(i > clear, "--setenv before --clearenv");
                a[i + 1].as_str()
            })
            .collect();
        names.sort_unstable();
        assert_eq!(names, vec!["HOME", "LANG", "PATH", "TERM"]);
    }
}
