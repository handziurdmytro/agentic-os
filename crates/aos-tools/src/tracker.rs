//! Read tracker for the edit staleness check.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use sha2::{Digest, Sha256};

/// Why an edit is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Staleness {
    /// The file was never read in this run.
    NotRead,
    /// The file changed since it was last read or written by a tool.
    Changed,
}

/// Remembers a sha256 digest per file the model has read. Invariant: in-memory per run, so it is
/// empty after a resume and an edit then needs a fresh read (fail-safe: can fail, never corrupt).
#[derive(Debug, Default)]
pub struct ReadTracker {
    seen: Mutex<HashMap<PathBuf, [u8; 32]>>,
}

fn digest(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

impl ReadTracker {
    /// An empty tracker.
    pub fn new() -> Self {
        Self::default()
    }

    /// Record the content `bytes` of `path` as seen (after a read or a successful write).
    pub fn record(&self, path: &Path, bytes: &[u8]) {
        let d = digest(bytes);
        let mut g = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        g.insert(path.to_path_buf(), d);
    }

    /// Check that `current` matches what was last recorded for `path`.
    pub fn check(&self, path: &Path, current: &[u8]) -> Result<(), Staleness> {
        let g = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        match g.get(path) {
            None => Err(Staleness::NotRead),
            Some(d) if *d == digest(current) => Ok(()),
            Some(_) => Err(Staleness::Changed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unread_is_not_read() {
        let t = ReadTracker::new();
        assert_eq!(t.check(Path::new("/a"), b"x"), Err(Staleness::NotRead));
    }

    #[test]
    fn changed_is_stale() {
        let t = ReadTracker::new();
        t.record(Path::new("/a"), b"x");
        assert_eq!(t.check(Path::new("/a"), b"x"), Ok(()));
        assert_eq!(t.check(Path::new("/a"), b"y"), Err(Staleness::Changed));
    }

    #[test]
    fn rerecord_after_write_is_fresh() {
        let t = ReadTracker::new();
        t.record(Path::new("/a"), b"x");
        t.record(Path::new("/a"), b"y");
        assert_eq!(t.check(Path::new("/a"), b"y"), Ok(()));
    }
}
