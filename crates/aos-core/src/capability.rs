use serde::{Deserialize, Serialize};

use crate::TaskNode;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Capability {
    Read { glob: String },
    Write { glob: String },
    Exec { program: String },
    Network { host: String },
    Mcp { server: String, tool: String },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CapabilitySet(pub Vec<Capability>);

impl CapabilitySet {
    pub fn for_node(node: &TaskNode, granted: &CapabilitySet) -> CapabilitySet {
        let mut caps: Vec<Capability> = Vec::new();
        for glob in &node.scope.write {
            let cap = Capability::Write { glob: glob.clone() };
            if !caps.contains(&cap) {
                caps.push(cap);
            }
        }
        for cap in &granted.0 {
            let passed = matches!(
                cap,
                Capability::Mcp { .. } | Capability::Network { .. } | Capability::Exec { .. }
            );
            if passed && !caps.contains(cap) {
                caps.push(cap.clone());
            }
        }
        CapabilitySet(caps)
    }

    pub fn restricts_writes(&self) -> bool {
        self.0.iter().any(|c| matches!(c, Capability::Write { .. }))
    }

    pub fn write_globs(&self) -> Vec<&str> {
        self.0
            .iter()
            .filter_map(|c| match c {
                Capability::Write { glob } => Some(glob.as_str()),
                _ => None,
            })
            .collect()
    }

    pub fn allows_write(&self, rel_path: &str) -> bool {
        if !self.restricts_writes() {
            return true;
        }
        let Some(path) = path_segments(rel_path) else {
            return false;
        };
        self.write_globs()
            .iter()
            .any(|g| validate_glob(g).is_ok() && glob_matches(g, &path))
    }

    pub fn allows_mcp(&self, server: &str, tool: &str) -> bool {
        self.0.iter().any(|c| match c {
            Capability::Mcp { server: s, tool: t } => s == server && (t == tool || t == "*"),
            _ => false,
        })
    }
}

pub fn validate_glob(glob: &str) -> Result<(), String> {
    if glob.trim().is_empty() {
        return Err("empty glob".to_owned());
    }
    if glob.trim() != glob {
        return Err(format!("{glob:?}: leading or trailing whitespace"));
    }
    if glob.starts_with('/') || glob.contains(":\\") || glob.starts_with('\\') {
        return Err(format!("{glob}: absolute path"));
    }
    if let Some(c) = glob
        .chars()
        .find(|c| matches!(c, '\\' | '[' | ']' | '{' | '}' | '\0'))
    {
        return Err(format!("{glob}: unsupported character {c:?}"));
    }
    for seg in glob.split('/') {
        match seg {
            "" => return Err(format!("{glob}: empty path segment")),
            "." | ".." => return Err(format!("{glob}: {seg} segment")),
            "**" => {}
            s if s.contains("**") => {
                return Err(format!("{glob}: ** must be a whole path segment"));
            }
            _ => {}
        }
    }
    Ok(())
}

fn path_segments(rel_path: &str) -> Option<Vec<&str>> {
    if rel_path.starts_with('/') || rel_path.contains('\\') {
        return None;
    }
    let mut out = Vec::new();
    for seg in rel_path.split('/') {
        match seg {
            "" | "." => {}
            ".." => return None,
            s => out.push(s),
        }
    }
    (!out.is_empty()).then_some(out)
}

fn glob_matches(glob: &str, path: &[&str]) -> bool {
    let pattern: Vec<&str> = glob.split('/').collect();
    match_segments(&pattern, path)
}

fn match_segments(pattern: &[&str], path: &[&str]) -> bool {
    match pattern.split_first() {
        None => path.is_empty(),
        Some((&"**", [])) => !path.is_empty(),
        Some((&"**", rest)) => (0..=path.len()).any(|skip| match_segments(rest, &path[skip..])),
        Some((first, rest)) => match path.split_first() {
            Some((seg, tail)) => match_segment(first, seg) && match_segments(rest, tail),
            None => false,
        },
    }
}

fn match_segment(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some((pi, ti));
            pi += 1;
        } else if let Some((sp, st)) = star {
            pi = sp + 1;
            ti = st + 1;
            star = Some((sp, st + 1));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|c| *c == '*')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Budget, Complexity, NodeId, Risk, Scope};

    fn node(write: &[&str]) -> TaskNode {
        TaskNode {
            id: NodeId::new("a").unwrap(),
            title: "a".into(),
            kind: "other".into(),
            goal: "g".into(),
            acceptance: vec!["ok".into()],
            scope: Scope {
                read: vec!["src/lib.rs".into()],
                write: write.iter().map(|s| (*s).to_owned()).collect(),
            },
            deps: vec![],
            complexity: Complexity::new(1).unwrap(),
            risk: Risk::Low,
            verify: vec!["true".into()],
            kb_refs: vec![],
            budget: Budget::default(),
        }
    }

    fn write_set(globs: &[&str]) -> CapabilitySet {
        CapabilitySet(
            globs
                .iter()
                .map(|g| Capability::Write {
                    glob: (*g).to_owned(),
                })
                .collect(),
        )
    }

    #[test]
    fn for_node_takes_write_scope_and_passes_grants_through() {
        let granted = CapabilitySet(vec![
            Capability::Mcp {
                server: "gh".into(),
                tool: "search".into(),
            },
            Capability::Network {
                host: "crates.io".into(),
            },
            Capability::Exec {
                program: "cargo".into(),
            },
            Capability::Write { glob: "**".into() },
            Capability::Read { glob: "**".into() },
        ]);
        let caps = CapabilitySet::for_node(&node(&["src/a.rs", "src/a.rs", "tests/**"]), &granted);
        assert_eq!(
            caps.0,
            vec![
                Capability::Write {
                    glob: "src/a.rs".into()
                },
                Capability::Write {
                    glob: "tests/**".into()
                },
                Capability::Mcp {
                    server: "gh".into(),
                    tool: "search".into()
                },
                Capability::Network {
                    host: "crates.io".into()
                },
                Capability::Exec {
                    program: "cargo".into()
                },
            ]
        );
        assert!(caps.restricts_writes());
        assert_eq!(caps.write_globs(), ["src/a.rs", "tests/**"]);
    }

    #[test]
    fn empty_write_scope_does_not_restrict_writes() {
        let caps = CapabilitySet::for_node(&node(&[]), &CapabilitySet::default());
        assert!(!caps.restricts_writes());
        assert!(caps.allows_write("anything/at/all.rs"));
        let net = CapabilitySet(vec![Capability::Network { host: "h".into() }]);
        assert!(!net.restricts_writes());
        assert!(net.allows_write("x"));
    }

    #[test]
    fn star_stays_in_a_segment_and_double_star_crosses() {
        let caps = write_set(&["src/*.rs", "docs/**", "a/**/b.txt", "Cargo.?oml"]);
        assert!(caps.allows_write("src/lib.rs"));
        assert!(caps.allows_write("./src/lib.rs"));
        assert!(!caps.allows_write("src/sub/lib.rs"));
        assert!(!caps.allows_write("src/lib.txt"));
        assert!(caps.allows_write("docs/x.md"));
        assert!(caps.allows_write("docs/a/b/c.md"));
        assert!(!caps.allows_write("docs"));
        assert!(caps.allows_write("a/b.txt"));
        assert!(caps.allows_write("a/x/y/b.txt"));
        assert!(!caps.allows_write("a/x/c.txt"));
        assert!(caps.allows_write("Cargo.toml"));
        assert!(!caps.allows_write("Cargo.lock"));
    }

    #[test]
    fn escaping_or_absolute_paths_are_never_allowed() {
        let caps = write_set(&["**"]);
        assert!(caps.allows_write("a/b"));
        assert!(!caps.allows_write("../a"));
        assert!(!caps.allows_write("a/../../b"));
        assert!(!caps.allows_write("/etc/passwd"));
        assert!(!caps.allows_write(""));
    }

    #[test]
    fn invalid_globs_match_nothing_and_are_reported() {
        for bad in [
            "", " a", "/abs", "a//b", "../x", "a/./b", "a**", "a/[ab]", "{a,b}", "a\\b",
        ] {
            assert!(validate_glob(bad).is_err(), "{bad:?}");
        }
        for good in ["a", "src/*.rs", "**", "**/x", "a/**/b?.rs", "*"] {
            assert!(validate_glob(good).is_ok(), "{good:?}");
        }
        let caps = write_set(&["src/[ab].rs"]);
        assert!(caps.restricts_writes());
        assert!(!caps.allows_write("src/a.rs"));
    }

    #[test]
    fn mcp_needs_a_matching_grant() {
        let caps = CapabilitySet(vec![
            Capability::Mcp {
                server: "gh".into(),
                tool: "search".into(),
            },
            Capability::Mcp {
                server: "fs".into(),
                tool: "*".into(),
            },
        ]);
        assert!(caps.allows_mcp("gh", "search"));
        assert!(!caps.allows_mcp("gh", "push"));
        assert!(caps.allows_mcp("fs", "anything"));
        assert!(!caps.allows_mcp("other", "search"));
        assert!(!CapabilitySet::default().allows_mcp("gh", "search"));
    }

    #[test]
    fn capability_set_round_trips() {
        let caps = write_set(&["src/**"]);
        let v = serde_json::to_value(&caps).unwrap();
        assert_eq!(v, serde_json::json!([{"kind": "write", "glob": "src/**"}]));
        let back: CapabilitySet = serde_json::from_value(v).unwrap();
        assert_eq!(back, caps);
    }
}
