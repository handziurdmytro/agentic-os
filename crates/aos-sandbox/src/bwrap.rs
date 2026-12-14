use crate::{Error, Result};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

pub(crate) const CHILD_PATH: &str = "/usr/local/bin:/usr/bin:/bin";
const SYSTEM_RO_TRY: [&str; 5] = ["/etc", "/bin", "/sbin", "/lib", "/lib64"];
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const PROBE_REASON_CAP: usize = 512;
pub(crate) const SANDBOX_CARGO_HOME: &str = "/tmp/cargo-home";

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn bwrap_argv(
    program: &Path,
    root: &Path,
    cwd: &Path,
    network: bool,
    extra_ro: &[PathBuf],
    cargo_home: Option<&Path>,
    env: &[(String, String)],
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
    if cargo_home.is_some() {
        a.extend([
            "--setenv".into(),
            "CARGO_HOME".into(),
            SANDBOX_CARGO_HOME.into(),
        ]);
        if !network {
            a.extend(["--setenv".into(), "CARGO_NET_OFFLINE".into(), "true".into()]);
        }
    }
    for (k, v) in env {
        a.extend(["--setenv".into(), k.clone(), v.clone()]);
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
    if let Some(home) = cargo_home {
        for sub in ["registry", "git"] {
            a.extend([
                "--ro-bind-try".into(),
                s(&home.join(sub)),
                format!("{SANDBOX_CARGO_HOME}/{sub}"),
            ]);
        }
    }
    a.extend(["--bind".into(), s(root), s(root)]);
    a.extend(["--chdir".into(), s(cwd), "--".into()]);
    a.extend(inner.iter().cloned());
    a
}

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
        argv_with_cargo(network, extra, None)
    }

    fn argv_with_cargo(network: bool, extra: &[&str], cargo_home: Option<&str>) -> Vec<String> {
        let extra: Vec<PathBuf> = extra.iter().map(PathBuf::from).collect();
        let cargo_home = cargo_home.map(PathBuf::from);
        bwrap_argv(
            Path::new("bwrap"),
            Path::new("/tmp/work"),
            Path::new("/tmp/work/sub"),
            network,
            &extra,
            cargo_home.as_deref(),
            &[],
            &["sh".to_owned(), "-c".to_owned(), "echo hi".to_owned()],
        )
    }

    #[test]
    fn argv_sets_passthrough_env_after_clearenv() {
        let env = vec![("CARGO_BUILD_JOBS".to_owned(), "2".to_owned())];
        let a = bwrap_argv(
            Path::new("bwrap"),
            Path::new("/tmp/work"),
            Path::new("/tmp/work"),
            false,
            &[],
            None,
            &env,
            &["true".to_owned()],
        );
        let set = a
            .windows(3)
            .position(|w| w[0] == "--setenv" && w[1] == "CARGO_BUILD_JOBS" && w[2] == "2");
        let set = set.unwrap_or(usize::MAX);
        assert!(pos(&a, "--clearenv") < set, "{a:?}");
        assert!(set < pos(&a, "--"), "{a:?}");
    }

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

    fn setenv_names(a: &[String]) -> Vec<&str> {
        let mut names: Vec<&str> = a
            .windows(2)
            .filter(|w| w[0] == "--setenv")
            .map(|w| w[1].as_str())
            .collect();
        names.sort_unstable();
        names
    }

    #[test]
    fn argv_binds_cargo_registry_and_git_ro_under_tmp() {
        let a = argv_with_cargo(false, &[], Some("/opt/cargo"));
        let b = binds(&a);
        for sub in ["registry", "git"] {
            assert!(
                b.contains(&(
                    "--ro-bind-try".into(),
                    format!("/opt/cargo/{sub}"),
                    format!("/tmp/cargo-home/{sub}")
                )),
                "{sub} missing: {a:?}"
            );
        }
        let tmpfs = a
            .windows(2)
            .position(|w| w[0] == "--tmpfs" && w[1] == "/tmp")
            .unwrap_or(usize::MAX);
        let reg = a
            .iter()
            .position(|v| v == "/tmp/cargo-home/registry")
            .unwrap_or(0);
        assert!(tmpfs < reg, "cargo binds must follow the /tmp tmpfs");
        assert!(reg < pos(&a, "--bind"));
        assert!(
            a.windows(3).any(|w| {
                w[0] == "--setenv" && w[1] == "CARGO_HOME" && w[2] == "/tmp/cargo-home"
            })
        );
    }

    #[test]
    fn argv_never_binds_cargo_home_itself() {
        let a = argv_with_cargo(true, &[], Some("/opt/cargo"));
        for (flag, src, _) in binds(&a) {
            assert_ne!(src, "/opt/cargo", "{flag} binds the cargo home: {a:?}");
        }
        assert!(
            binds(&a)
                .iter()
                .all(|(_, _, dest)| dest != "/tmp/cargo-home")
        );
    }

    #[test]
    fn argv_cargo_offline_only_without_network() {
        let off = argv_with_cargo(false, &[], Some("/opt/cargo"));
        assert!(
            off.windows(3)
                .any(|w| { w[0] == "--setenv" && w[1] == "CARGO_NET_OFFLINE" && w[2] == "true" })
        );
        let on = argv_with_cargo(true, &[], Some("/opt/cargo"));
        assert_eq!(
            setenv_names(&on),
            vec!["CARGO_HOME", "HOME", "LANG", "PATH", "TERM"]
        );
    }

    #[test]
    fn argv_without_cargo_home_adds_nothing() {
        let with_none = argv_with_cargo(false, &[], None);
        assert_eq!(with_none, argv(false, &[]));
        assert_eq!(
            setenv_names(&with_none),
            vec!["HOME", "LANG", "PATH", "TERM"]
        );
        assert!(with_none.iter().all(|v| !v.contains("cargo-home")));
    }
}
