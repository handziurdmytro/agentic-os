use std::collections::BTreeSet;
use std::path::Path;
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

pub const DEFAULT_MAP_BYTES: usize = 12_000;
pub const MAX_READ_PATHS: usize = 8;
const MAX_ITEMS_PER_FILE: usize = 16;
const MAX_SCAN_BYTES: u64 = 4 * 1024 * 1024;
const SKIPPED_DIRS: [&str; 3] = [".git", "target", "node_modules"];

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoMap {
    pub text: String,
    pub total_files: usize,
    pub listed_files: usize,
}

pub fn repo_map(workdir: &Path, max_bytes: usize) -> RepoMap {
    let mut files = list_files(workdir);
    files.sort();
    files.dedup();
    let lines: Vec<String> = files.iter().map(|f| describe(workdir, f)).collect();
    let total = lines.len();
    let mut text = String::new();
    let mut listed = 0;
    let fits_all = lines.iter().map(|l| l.len() + 1).sum::<usize>() <= max_bytes;
    let budget = if fits_all {
        max_bytes
    } else {
        max_bytes.saturating_sub(footer(total).len())
    };
    for line in &lines {
        if text.len() + line.len() + 1 > budget {
            break;
        }
        text.push_str(line);
        text.push('\n');
        listed += 1;
    }
    if listed < total {
        text.push_str(&footer(total - listed));
    }
    RepoMap {
        text: text.trim_end().to_owned(),
        total_files: total,
        listed_files: listed,
    }
}

fn footer(more: usize) -> String {
    format!("… {more} more files")
}

fn list_files(root: &Path) -> Vec<String> {
    if let Some(files) = git_files(root) {
        return files;
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out
}

fn git_files(root: &Path) -> Option<Vec<String>> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args([
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let files: Vec<String> = String::from_utf8_lossy(&output.stdout)
        .split('\0')
        .filter(|p| !p.is_empty() && root.join(p).is_file())
        .map(str::to_owned)
        .collect();
    Some(files)
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            if name.starts_with('.') || SKIPPED_DIRS.contains(&name.as_str()) {
                continue;
            }
            walk(root, &entry.path(), out);
        } else if kind.is_file()
            && let Ok(rel) = entry.path().strip_prefix(root)
        {
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
}

fn describe(root: &Path, rel: &str) -> String {
    let path = root.join(rel);
    let large = std::fs::metadata(&path).is_ok_and(|m| m.len() > MAX_SCAN_BYTES);
    if large {
        return format!("{rel} (large file)");
    }
    let Ok(bytes) = std::fs::read(&path) else {
        return format!("{rel} (unreadable)");
    };
    if bytes.contains(&0) {
        return format!("{rel} (binary)");
    }
    let text = String::from_utf8_lossy(&bytes);
    let lines = text.lines().count();
    if rel.ends_with(".rs") {
        let items = pub_items(&text);
        if !items.is_empty() {
            return format!("{rel} ({lines} lines): {}", items.join(", "));
        }
    }
    format!("{rel} ({lines} lines)")
}

pub fn pub_items(source: &str) -> Vec<String> {
    let mut items = Vec::new();
    for line in source.lines() {
        let Some(mut rest) = line.strip_prefix("pub ") else {
            continue;
        };
        loop {
            if let Some(r) = rest.strip_prefix("async ") {
                rest = r;
            } else if let Some(r) = rest.strip_prefix("unsafe ") {
                rest = r;
            } else if rest.starts_with("const fn ") {
                rest = &rest["const ".len()..];
            } else {
                break;
            }
        }
        let Some((kw, tail)) = rest.split_once(' ') else {
            continue;
        };
        if !matches!(
            kw,
            "fn" | "struct" | "enum" | "trait" | "mod" | "const" | "type"
        ) {
            continue;
        }
        let name: String = tail
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if name.is_empty() {
            continue;
        }
        if items.len() == MAX_ITEMS_PER_FILE {
            items.push("…".to_owned());
            break;
        }
        items.push(format!("{kw} {name}"));
    }
    items
}

#[derive(Debug, Clone, Default)]
pub struct MapIndex {
    files: BTreeSet<String>,
    dirs: BTreeSet<String>,
}

impl MapIndex {
    pub fn parse(map: &str) -> Self {
        let mut index = Self::default();
        for line in map.lines() {
            if line.starts_with('…') {
                continue;
            }
            let Some((path, _)) = line.split_once(" (") else {
                continue;
            };
            index.files.insert(path.to_owned());
            let mut dir = path;
            while let Some((parent, _)) = dir.rsplit_once('/') {
                index.dirs.insert(parent.to_owned());
                dir = parent;
            }
        }
        index
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    pub fn accepts(&self, path: &str) -> bool {
        if self.files.contains(path) {
            return true;
        }
        match path.rsplit_once('/') {
            Some((parent, name)) => !name.is_empty() && self.dirs.contains(parent),
            None => true,
        }
    }
}

pub fn clean_read_paths(raw: Vec<String>, index: &MapIndex) -> (Vec<String>, usize) {
    let total = raw.len();
    let mut kept: Vec<String> = Vec::new();
    for p in raw {
        let p = p.trim().trim_start_matches("./").to_owned();
        if !is_safe(&p) || (!index.is_empty() && !index.accepts(&p)) || kept.contains(&p) {
            continue;
        }
        if kept.len() < MAX_READ_PATHS {
            kept.push(p);
        }
    }
    let dropped = total - kept.len();
    (kept, dropped)
}

fn is_safe(p: &str) -> bool {
    !p.is_empty()
        && !p.ends_with('/')
        && !p.starts_with('/')
        && !p.starts_with('\\')
        && !p.contains('\0')
        && !p.contains(":\\")
        && !p.split(['/', '\\']).any(|c| c == ".." || c.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    struct Dir(std::path::PathBuf);

    impl Dir {
        fn new() -> Self {
            let n = NEXT.fetch_add(1, Ordering::SeqCst);
            let path =
                std::env::temp_dir().join(format!("aos-repo-map-{}-{n}", std::process::id()));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn write(&self, rel: &str, body: &str) {
            let p = self.0.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, body).unwrap();
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn git(dir: &Dir, args: &[&str]) {
        let status = Command::new("git")
            .arg("-C")
            .arg(&dir.0)
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn git_repo_lists_tracked_and_untracked_sorted_without_ignored() {
        let d = Dir::new();
        git(&d, &["init", "-q"]);
        d.write("src/b.rs", "pub fn b() {}\n");
        d.write("README.md", "one\ntwo\n");
        d.write(".gitignore", "target/\n");
        d.write("target/out.txt", "x\n");
        git(&d, &["add", "src/b.rs", "README.md", ".gitignore"]);
        d.write("src/a.rs", "pub struct A;\n");
        let map = repo_map(&d.0, DEFAULT_MAP_BYTES);
        let paths: Vec<&str> = map
            .text
            .lines()
            .map(|l| l.split_once(" (").unwrap().0)
            .collect();
        assert_eq!(paths, [".gitignore", "README.md", "src/a.rs", "src/b.rs"]);
        assert!(map.text.contains("README.md (2 lines)"));
        assert_eq!(map.total_files, 4);
        assert_eq!(map.listed_files, 4);
    }

    #[test]
    fn non_git_dir_walk_skips_hidden_target_and_node_modules() {
        let d = Dir::new();
        d.write("lib/x.py", "print(1)\n");
        d.write("main.go", "package main\n");
        d.write(".hidden/secret.txt", "s\n");
        d.write("target/debug/o.txt", "o\n");
        d.write("node_modules/m/i.js", "i\n");
        d.write(".git/config", "c\n");
        let map = repo_map(&d.0, DEFAULT_MAP_BYTES);
        assert_eq!(map.text, "lib/x.py (1 lines)\nmain.go (1 lines)");
    }

    #[test]
    fn rust_files_list_top_level_pub_items_only() {
        let src = "pub fn run() {}\npub(crate) fn hidden() {}\npub async fn go() {}\n\
pub const fn limit() -> u8 { 1 }\npub const MAX: u8 = 1;\npub struct Cfg;\npub enum Mode {}\n\
pub trait Seam {}\npub mod util;\npub type Id = u8;\nfn private() {}\nimpl Cfg {\n    pub fn new() {}\n}\n";
        assert_eq!(
            pub_items(src),
            [
                "fn run",
                "fn go",
                "fn limit",
                "const MAX",
                "struct Cfg",
                "enum Mode",
                "trait Seam",
                "mod util",
                "type Id"
            ]
        );
        let d = Dir::new();
        d.write("a.rs", src);
        d.write("b.txt", "pub fn nope() {}\n");
        let map = repo_map(&d.0, DEFAULT_MAP_BYTES);
        assert!(map.text.contains("a.rs (14 lines): fn run, fn go"));
        assert!(map.text.contains("b.txt (1 lines)\n") || map.text.ends_with("b.txt (1 lines)"));
        assert!(!map.text.contains("nope"));
    }

    #[test]
    fn truncation_is_deterministic_and_ends_with_a_count_line() {
        let d = Dir::new();
        for i in 0..20 {
            d.write(&format!("f{i:02}.txt"), "x\n");
        }
        let a = repo_map(&d.0, 100);
        let b = repo_map(&d.0, 100);
        assert_eq!(a, b);
        assert!(a.text.len() <= 100);
        assert!(a.text.starts_with("f00.txt (1 lines)\nf01.txt"));
        let last = a.text.lines().last().unwrap();
        assert_eq!(last, format!("… {} more files", 20 - a.listed_files));
        assert!(a.listed_files < 20 && a.listed_files > 0);
        assert_eq!(a.total_files, 20);
        let all = repo_map(&d.0, 100_000);
        assert_eq!(all.listed_files, 20);
        assert!(!all.text.contains("more files"));
    }

    #[test]
    fn read_paths_drop_absolute_parent_and_unknown_dirs() {
        let index = MapIndex::parse(
            "src/lib.rs (3 lines): fn a\nsrc/util/mod.rs (1 lines)\nREADME.md (2 lines)\n… 4 more files",
        );
        let raw = [
            "src/lib.rs",
            "./src/lib.rs",
            "/etc/passwd",
            "../x.rs",
            "src/../../y.rs",
            "src/new.rs",
            "src/util/more.rs",
            "nowhere/new.rs",
            "NOTES.md",
            "src/",
            "",
        ]
        .map(String::from)
        .to_vec();
        let (kept, dropped) = clean_read_paths(raw, &index);
        assert_eq!(
            kept,
            ["src/lib.rs", "src/new.rs", "src/util/more.rs", "NOTES.md"]
        );
        assert_eq!(dropped, 7);
    }

    #[test]
    fn read_paths_are_capped_and_deduplicated() {
        let raw: Vec<String> = (0..12).map(|i| format!("f{i}.txt")).collect();
        let (kept, dropped) = clean_read_paths(raw, &MapIndex::default());
        assert_eq!(kept.len(), MAX_READ_PATHS);
        assert_eq!(dropped, 4);
    }
}
