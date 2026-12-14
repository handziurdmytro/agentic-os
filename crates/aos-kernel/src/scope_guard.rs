use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;

use aos_core::CapabilitySet;
use sha2::{Digest, Sha256};
use tokio::process::Command;

#[derive(Debug, Clone)]
enum Content {
    Missing,
    File(Vec<u8>, std::fs::Permissions),
    Link(PathBuf),
    Other,
}

impl Content {
    fn read(path: &Path) -> Content {
        match std::fs::symlink_metadata(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Content::Missing,
            Err(_) => Content::Other,
            Ok(m) if m.file_type().is_symlink() => {
                std::fs::read_link(path).map_or(Content::Other, Content::Link)
            }
            Ok(m) if m.is_file() => std::fs::read(path).map_or(Content::Other, |bytes| {
                Content::File(bytes, m.permissions())
            }),
            Ok(_) => Content::Other,
        }
    }

    fn digest(&self) -> [u8; 32] {
        let mut h = Sha256::new();
        match self {
            Content::Missing => h.update(b"missing"),
            Content::File(bytes, _) => {
                h.update(b"file:");
                h.update(bytes);
            }
            Content::Link(target) => {
                h.update(b"link:");
                h.update(target.to_string_lossy().as_bytes());
            }
            Content::Other => h.update(b"other"),
        }
        h.finalize().into()
    }
}

struct Saved {
    digest: [u8; 32],
    content: Content,
}

pub(crate) struct WorkdirSnapshot {
    root: PathBuf,
    dirty: BTreeMap<String, Saved>,
}

enum Origin<'a> {
    Dirty(&'a Content),
    Clean,
}

async fn git(root: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .arg("--literal-pathspecs")
        .args(["-c", "core.fsmonitor=false", "-c", "core.quotepath=false"])
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|e| format!("cannot run git: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "git {} failed: {}",
            args.first().copied().unwrap_or_default(),
            err.lines().next().unwrap_or_default()
        ));
    }
    Ok(out.stdout)
}

async fn dirty_paths(root: &Path) -> Result<BTreeSet<String>, String> {
    let prefix = git(root, &["rev-parse", "--show-prefix"]).await?;
    let prefix = String::from_utf8_lossy(&prefix).trim_end().to_owned();
    let raw = git(
        root,
        &[
            "status",
            "--porcelain",
            "-z",
            "--untracked-files=all",
            "--",
            ".",
        ],
    )
    .await?;
    Ok(parse_status(&raw)
        .into_iter()
        .filter_map(|p| p.strip_prefix(&prefix).map(str::to_owned))
        .filter(|p| !p.is_empty())
        .collect())
}

fn parse_status(raw: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(raw);
    let mut fields = text.split('\0');
    let mut out = Vec::new();
    while let Some(rec) = fields.next() {
        if rec.len() < 4 {
            continue;
        }
        let (xy, path) = rec.split_at(3);
        out.push(path.to_owned());
        if (xy.contains('R') || xy.contains('C'))
            && let Some(orig) = fields.next()
        {
            out.push(orig.to_owned());
        }
    }
    out
}

fn safe_parent(root: &Path, rel: &str) -> Result<(), String> {
    let mut cur = root.to_path_buf();
    let parts: Vec<&str> = rel.split('/').collect();
    for part in &parts[..parts.len().saturating_sub(1)] {
        if matches!(*part, "" | "." | "..") {
            return Err(format!("{rel}: unsafe path"));
        }
        cur.push(part);
        if std::fs::symlink_metadata(&cur).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(format!("{rel}: goes through a symlink"));
        }
    }
    Ok(())
}

fn remove_entry(path: &Path, rel: &str) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("{rel}: {e}")),
        Ok(m) if m.is_dir() => Err(format!("{rel}: is now a directory")),
        Ok(_) => std::fs::remove_file(path).map_err(|e| format!("{rel}: {e}")),
    }
}

fn prune_empty_parents(root: &Path, rel: &str) {
    let mut dir = root.join(rel);
    while dir.pop() && dir.starts_with(root) && dir != root {
        if std::fs::remove_dir(&dir).is_err() {
            break;
        }
    }
}

fn restore(root: &Path, rel: &str, content: &Content) -> Result<(), String> {
    safe_parent(root, rel)?;
    let path = root.join(rel);
    match content {
        Content::Other => Err(format!("{rel}: was not a regular file or symlink")),
        Content::Missing => {
            remove_entry(&path, rel)?;
            prune_empty_parents(root, rel);
            Ok(())
        }
        Content::File(bytes, perms) => {
            remove_entry(&path, rel)?;
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| format!("{rel}: {e}"))?;
            }
            std::fs::write(&path, bytes).map_err(|e| format!("{rel}: {e}"))?;
            std::fs::set_permissions(&path, perms.clone()).map_err(|e| format!("{rel}: {e}"))
        }
        Content::Link(target) => {
            remove_entry(&path, rel)?;
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| format!("{rel}: {e}"))?;
            }
            std::os::unix::fs::symlink(target, &path).map_err(|e| format!("{rel}: {e}"))
        }
    }
}

impl WorkdirSnapshot {
    pub(crate) fn clean(root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
            dirty: BTreeMap::new(),
        }
    }

    pub(crate) async fn take(root: &Path) -> Result<Self, String> {
        let dirty = dirty_paths(root)
            .await?
            .into_iter()
            .map(|p| {
                let content = Content::read(&root.join(&p));
                let saved = Saved {
                    digest: content.digest(),
                    content,
                };
                (p, saved)
            })
            .collect();
        Ok(Self {
            root: root.to_path_buf(),
            dirty,
        })
    }

    async fn changed(&self) -> Result<Vec<(String, Origin<'_>)>, String> {
        let now = dirty_paths(&self.root).await?;
        let mut out = Vec::new();
        let all: BTreeSet<&String> = now.iter().chain(self.dirty.keys()).collect();
        for p in all {
            match self.dirty.get(p) {
                Some(saved) => {
                    if Content::read(&self.root.join(p)).digest() != saved.digest {
                        out.push((p.clone(), Origin::Dirty(&saved.content)));
                    }
                }
                None => out.push((p.clone(), Origin::Clean)),
            }
        }
        Ok(out)
    }

    async fn revert_clean(&self, rel: &str) -> Result<(), String> {
        let head = format!("HEAD:./{rel}");
        if git(&self.root, &["cat-file", "-e", &head]).await.is_ok() {
            git(&self.root, &["checkout", "HEAD", "--", rel])
                .await
                .map(|_| ())
        } else {
            git(
                &self.root,
                &["rm", "--cached", "-q", "--ignore-unmatch", "--", rel],
            )
            .await?;
            safe_parent(&self.root, rel)?;
            remove_entry(&self.root.join(rel), rel)?;
            prune_empty_parents(&self.root, rel);
            Ok(())
        }
    }

    pub(crate) async fn enforce(&self, caps: &CapabilitySet) -> Option<String> {
        let changed = match self.changed().await {
            Ok(c) => c,
            Err(e) => return Some(format!("the write scope check failed: {e}")),
        };
        let outside: Vec<(String, Origin<'_>)> = changed
            .into_iter()
            .filter(|(p, _)| !caps.allows_write(p))
            .collect();
        if outside.is_empty() {
            return None;
        }
        let mut failed = Vec::new();
        for (p, origin) in &outside {
            let res = match origin {
                Origin::Dirty(content) => restore(&self.root, p, content),
                Origin::Clean => self.revert_clean(p).await,
            };
            if let Err(e) = res {
                failed.push(e);
            }
        }
        let paths: Vec<&str> = outside.iter().map(|(p, _)| p.as_str()).collect();
        let mut reason = format!(
            "the attempt wrote outside this node's write scope: {}; allowed: {}; those changes were reverted",
            paths.join(", "),
            caps.write_globs().join(", ")
        );
        if !failed.is_empty() {
            reason.push_str(&format!("; could not revert: {}", failed.join("; ")));
        }
        Some(reason)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_records_keep_both_rename_paths() {
        let raw = b"R  new.rs\0old.rs\0?? a b.txt\0 M src/x.rs\0";
        assert_eq!(
            parse_status(raw),
            ["new.rs", "old.rs", "a b.txt", "src/x.rs"]
        );
    }

    #[test]
    fn restore_refuses_a_symlinked_parent() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("link")).unwrap();
        let content = Content::File(
            b"x".to_vec(),
            std::fs::metadata(dir.path()).unwrap().permissions(),
        );
        assert!(restore(dir.path(), "link/f", &content).is_err());
        assert!(!outside.path().join("f").exists());
    }
}
