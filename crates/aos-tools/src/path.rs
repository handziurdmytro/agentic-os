//! Path confinement: resolve a model-supplied path to a location inside the worktree root.

use std::path::{Component, Path, PathBuf};

/// Why a path was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PathError {
    /// The requested path was empty.
    #[error("path is empty")]
    Empty,
    /// The path resolves outside the root.
    #[error("path is outside the workspace root")]
    OutsideRoot,
}

fn normalize(p: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::Prefix(_) | Component::RootDir => out.push(c.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            Component::Normal(s) => out.push(s),
        }
    }
    Some(out)
}

/// Resolve `requested` against `root` (absolute, canonical). Invariant: the result starts with
/// `root` and no symlink on its existing part leads outside `root`.
///
/// `.` and `..` are normalised lexically first. Then each existing component is inspected with
/// `symlink_metadata`: a symlink must canonicalize (whole chain resolved) to a path inside
/// `root`; a dangling or looping symlink is rejected as `OutsideRoot` (fail-safe). The walk stops
/// at the first component that does not exist, so a new file or directory under an existing
/// in-root directory is allowed. Any other stat error is also `OutsideRoot`.
///
/// Limit (TOCTOU): the check is a snapshot. A symlink created between `resolve` and the tool's
/// open/write is followed by the OS; the sandbox, not this function, bounds that race.
pub fn resolve(root: &Path, requested: &str) -> Result<PathBuf, PathError> {
    if requested.is_empty() {
        return Err(PathError::Empty);
    }
    let req = Path::new(requested);
    let joined = if req.is_absolute() {
        req.to_path_buf()
    } else {
        root.join(req)
    };
    let norm = normalize(&joined).ok_or(PathError::OutsideRoot)?;
    if !norm.starts_with(root) {
        return Err(PathError::OutsideRoot);
    }
    let rel = norm
        .strip_prefix(root)
        .map_err(|_| PathError::OutsideRoot)?;
    // Walk from root; `cur` is always a real (symlink-free) path inside root.
    let mut cur = root.to_path_buf();
    for c in rel.components() {
        cur.push(c.as_os_str());
        match std::fs::symlink_metadata(&cur) {
            Ok(m) if m.file_type().is_symlink() => {
                let target = cur.canonicalize().map_err(|_| PathError::OutsideRoot)?;
                if !target.starts_with(root) {
                    return Err(PathError::OutsideRoot);
                }
                cur = target;
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(_) => return Err(PathError::OutsideRoot),
        }
    }
    Ok(norm)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> (tempfile::TempDir, PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let r = d.path().canonicalize().unwrap();
        (d, r)
    }

    #[test]
    fn relative_inside_ok() {
        let (_d, r) = root();
        std::fs::create_dir(r.join("a")).unwrap();
        assert_eq!(resolve(&r, "a/./b/../c.txt").unwrap(), r.join("a/c.txt"));
        assert_eq!(resolve(&r, ""), Err(PathError::Empty));
    }

    #[test]
    fn dotdot_escape_rejected() {
        let (_d, r) = root();
        assert_eq!(resolve(&r, "../x"), Err(PathError::OutsideRoot));
        assert_eq!(resolve(&r, "a/../../x"), Err(PathError::OutsideRoot));
    }

    #[test]
    fn absolute_outside_rejected() {
        let (_d, r) = root();
        assert_eq!(resolve(&r, "/etc/passwd"), Err(PathError::OutsideRoot));
        let inside = r.join("f.txt");
        assert_eq!(resolve(&r, inside.to_str().unwrap()).unwrap(), inside);
    }

    #[test]
    fn symlink_escape_rejected() {
        let (_d, r) = root();
        let (_o, outside) = root();
        std::os::unix::fs::symlink(&outside, r.join("link")).unwrap();
        assert_eq!(resolve(&r, "link/new.txt"), Err(PathError::OutsideRoot));
        assert_eq!(resolve(&r, "link"), Err(PathError::OutsideRoot));
        // Dangling symlink to a missing file outside root.
        std::os::unix::fs::symlink(outside.join("missing.txt"), r.join("evil")).unwrap();
        assert_eq!(resolve(&r, "evil"), Err(PathError::OutsideRoot));
        // Dangling symlink directory outside root.
        std::os::unix::fs::symlink(outside.join("nodir"), r.join("d")).unwrap();
        assert_eq!(resolve(&r, "d/x"), Err(PathError::OutsideRoot));
        // Chain: dangling in-root link -> link -> missing outside target.
        std::os::unix::fs::symlink(r.join("evil"), r.join("chain")).unwrap();
        assert_eq!(resolve(&r, "chain"), Err(PathError::OutsideRoot));
        // Symlink to an in-root dir is fine; an escaping link behind it is still caught.
        std::fs::create_dir(r.join("sub")).unwrap();
        std::os::unix::fs::symlink(r.join("sub"), r.join("inlink")).unwrap();
        assert_eq!(resolve(&r, "inlink/f.txt").unwrap(), r.join("inlink/f.txt"));
        std::os::unix::fs::symlink(&outside, r.join("sub/out")).unwrap();
        assert_eq!(resolve(&r, "inlink/out/f"), Err(PathError::OutsideRoot));
    }

    #[test]
    fn new_file_in_existing_dir_ok() {
        let (_d, r) = root();
        std::fs::create_dir(r.join("d")).unwrap();
        assert_eq!(resolve(&r, "d/new.rs").unwrap(), r.join("d/new.rs"));
        assert_eq!(resolve(&r, "nodir/new.rs").unwrap(), r.join("nodir/new.rs"));
    }
}
