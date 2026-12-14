use std::io::Read;
use std::path::{Path, PathBuf};

pub const MAX_INSTRUCTION_BYTES: u64 = 32 * 1024;

pub const TRUNCATION_MARKER: &str = "[truncated]";

pub const ROOT_INSTRUCTION_FILES: [&str; 2] = ["CLAUDE.md", "AGENTS.md"];

pub const RULES_DIR: &str = ".claude/rules";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Instruction {
    pub path: String,
    pub text: String,
    pub root: bool,
}

pub fn load(workdir: &Path, write: &[String], read: &[String]) -> Vec<Instruction> {
    let Ok(root) = workdir.canonicalize() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for name in ROOT_INSTRUCTION_FILES {
        if let Some(text) = read_inside(&root, &root.join(name)) {
            out.push(Instruction {
                path: name.to_owned(),
                text: split_front_matter(&text).1.trim().to_owned(),
                root: true,
            });
            break;
        }
    }
    let Ok(dir) = std::fs::read_dir(root.join(RULES_DIR)) else {
        return out;
    };
    let mut names: Vec<String> = dir
        .filter_map(|e| e.ok())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.ends_with(".md"))
        .collect();
    names.sort();
    for name in names {
        let rel = format!("{RULES_DIR}/{name}");
        let Some(text) = read_inside(&root, &root.join(&rel)) else {
            continue;
        };
        let (paths, body) = split_front_matter(&text);
        let applies = match paths {
            None => true,
            Some(globs) => globs
                .iter()
                .any(|g| write.iter().chain(read.iter()).any(|p| globs_overlap(g, p))),
        };
        if applies {
            out.push(Instruction {
                path: rel,
                text: body.trim().to_owned(),
                root: false,
            });
        }
    }
    out
}

fn read_inside(root: &Path, path: &Path) -> Option<String> {
    let full: PathBuf = path.canonicalize().ok()?;
    if !full.starts_with(root) || !full.is_file() {
        return None;
    }
    let file = std::fs::File::open(&full).ok()?;
    let len = file.metadata().ok()?.len();
    let mut buf = Vec::new();
    file.take(MAX_INSTRUCTION_BYTES)
        .read_to_end(&mut buf)
        .ok()?;
    let mut text = String::from_utf8_lossy(&buf).into_owned();
    if len > MAX_INSTRUCTION_BYTES {
        text.push('\n');
        text.push_str(TRUNCATION_MARKER);
    }
    Some(text)
}

pub fn split_front_matter(text: &str) -> (Option<Vec<String>>, &str) {
    let Some(rest) = text
        .strip_prefix("---\n")
        .or_else(|| text.strip_prefix("---\r\n"))
    else {
        return (None, text);
    };
    let mut offset = 0;
    for line in rest.split_inclusive('\n') {
        if line.trim_end() == "---" {
            let head = &rest[..offset];
            let body = &rest[offset + line.len()..];
            return (parse_paths(head), body);
        }
        offset += line.len();
    }
    (None, text)
}

fn unquote(s: &str) -> String {
    s.trim().trim_matches(|c| c == '"' || c == '\'').to_owned()
}

fn parse_paths(head: &str) -> Option<Vec<String>> {
    let mut lines = head.lines();
    while let Some(line) = lines.next() {
        let Some(value) = line.strip_prefix("paths:") else {
            continue;
        };
        let value = value.trim();
        if let Some(inner) = value.strip_prefix('[') {
            let inner = inner.trim_end_matches(']');
            return Some(
                inner
                    .split(',')
                    .map(unquote)
                    .filter(|s| !s.is_empty())
                    .collect(),
            );
        }
        if !value.is_empty() {
            return Some(vec![unquote(value)]);
        }
        let mut out = Vec::new();
        for next in lines.by_ref() {
            match next.trim_start().strip_prefix("- ") {
                Some(item) => out.push(unquote(item)),
                None if next.trim().is_empty() => {}
                None => break,
            }
        }
        return Some(out);
    }
    None
}

fn segment_match(pattern: &str, text: &str) -> bool {
    fn go(p: &[char], t: &[char]) -> bool {
        match p.split_first() {
            None => t.is_empty(),
            Some(('*', rest)) => (0..=t.len()).any(|i| go(rest, &t[i..])),
            Some(('?', rest)) => !t.is_empty() && go(rest, &t[1..]),
            Some((c, rest)) => t.first() == Some(c) && go(rest, &t[1..]),
        }
    }
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    go(&p, &t)
}

fn segments_compatible(a: &str, b: &str) -> bool {
    if a.contains(['[', '{']) || b.contains(['[', '{']) {
        return true;
    }
    match (a.contains(['*', '?']), b.contains(['*', '?'])) {
        (false, false) => a == b,
        (true, false) => segment_match(a, b),
        (false, true) => segment_match(b, a),
        (true, true) => true,
    }
}

fn overlap(a: &[&str], b: &[&str]) -> bool {
    match (a.split_first(), b.split_first()) {
        (None, None) => true,
        (Some((&"**", ar)), _) => overlap(ar, b) || (!b.is_empty() && overlap(a, &b[1..])),
        (_, Some((&"**", br))) => overlap(a, br) || (!a.is_empty() && overlap(&a[1..], b)),
        (Some((x, ar)), Some((y, br))) => segments_compatible(x, y) && overlap(ar, br),
        _ => false,
    }
}

pub fn globs_overlap(a: &str, b: &str) -> bool {
    let norm = |s: &'_ str| s.trim_start_matches("./").to_owned();
    let (a, b) = (norm(a), norm(b));
    let sa: Vec<&str> = a.split('/').filter(|s| !s.is_empty()).collect();
    let sb: Vec<&str> = b.split('/').filter(|s| !s.is_empty()).collect();
    overlap(&sa, &sb)
}
