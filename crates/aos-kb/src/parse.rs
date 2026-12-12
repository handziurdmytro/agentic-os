use std::path::Path;

use crate::{Entry, EntryType, Error, Frontmatter, Result};

const REQUIRED: [&str; 10] = [
    "id",
    "type",
    "title",
    "summary",
    "tags",
    "related",
    "sources",
    "status",
    "confidence",
    "last_verified",
];

pub fn parse_entry(path: &Path, text: &str) -> Result<Entry> {
    let invalid = |problems: Vec<String>| Error::Invalid {
        path: path.to_path_buf(),
        problems,
    };
    let mut lines = text.split('\n');
    if lines.next() != Some("---") {
        return Err(invalid(vec!["missing or unclosed frontmatter".into()]));
    }
    let mut pairs: Vec<(String, String)> = Vec::new();
    let mut problems = Vec::new();
    let mut closed = false;
    for line in lines.by_ref() {
        if line == "---" {
            closed = true;
            break;
        }
        match line.split_once(':') {
            None => problems.push(format!("malformed frontmatter line: {line}")),
            Some((k, v)) => pairs.push((k.to_string(), unquote(v.trim_matches([' ', '\t'])))),
        }
    }
    if !closed {
        return Err(invalid(vec!["missing or unclosed frontmatter".into()]));
    }
    let body = lines.collect::<Vec<_>>().join("\n");
    let get = |k: &str| {
        pairs
            .iter()
            .find(|(key, _)| key == k)
            .map(|(_, v)| v.as_str())
            .unwrap_or("")
    };

    for k in REQUIRED {
        if get(k).is_empty() {
            problems.push(format!("missing or empty '{k}'"));
        }
    }
    let id = get("id");
    let type_s = get("type");
    let summary = get("summary");
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string();

    if !is_kebab(id) {
        problems.push(format!("id '{id}' is not kebab-case"));
    }
    if stem.to_lowercase() != id {
        problems.push(format!(
            "id '{id}' must equal the lowercased file name '{}'",
            stem.to_lowercase()
        ));
    }
    let entry_type = EntryType::parse(type_s);
    if entry_type.is_none() {
        problems.push(format!("bad type '{type_s}'"));
    }
    let status = get("status");
    if !matches!(status, "draft" | "active" | "deprecated" | "superseded") {
        problems.push(format!("bad status '{status}'"));
    }
    let confidence = get("confidence");
    if !matches!(confidence, "verified" | "inferred") {
        problems.push(format!("bad confidence '{confidence}'"));
    }
    let last_verified = get("last_verified");
    if !is_last_verified(last_verified) {
        problems.push(format!(
            "last_verified '{last_verified}' must be YYYY-MM-DD@short-sha"
        ));
    }
    let chars = summary.chars().count();
    if chars > 200 {
        problems.push(format!("summary is {chars} chars (max 200)"));
    }
    let mut lists: Vec<Vec<String>> = Vec::new();
    for k in ["tags", "related", "sources"] {
        let v = get(k);
        if v.starts_with('[') && v.ends_with(']') {
            lists.push(list_items(v));
        } else {
            problems.push(format!("'{k}' must be an inline list [a, b]"));
            lists.push(Vec::new());
        }
        if matches!(k, "tags" | "sources") && v == "[]" {
            problems.push(format!("{k} must not be empty"));
        }
    }
    let decision = get("decision");
    if entry_type == Some(EntryType::Adr) {
        if !matches!(
            decision,
            "proposed" | "accepted" | "rejected" | "superseded"
        ) {
            problems
                .push("adr needs 'decision: proposed|accepted|rejected|superseded'".to_string());
        }
        if !is_adr_stem(&stem) {
            problems.push("adr file name must be ADR-NNNN-<slug>.md".to_string());
        }
    }
    if let Some(t) = entry_type {
        let lines = text.matches('\n').count();
        if lines > t.max_lines() {
            problems.push(format!(
                "{lines} lines (max {} for {type_s})",
                t.max_lines()
            ));
        }
    }

    let Some(entry_type) = entry_type else {
        return Err(invalid(problems));
    };
    if !problems.is_empty() {
        return Err(invalid(problems));
    }
    let sources = lists.pop().unwrap_or_default();
    let related = lists.pop().unwrap_or_default();
    let tags = lists.pop().unwrap_or_default();
    Ok(Entry {
        frontmatter: Frontmatter {
            id: id.to_string(),
            entry_type,
            title: get("title").to_string(),
            summary: summary.to_string(),
            tags,
            related,
            sources,
            status: status.to_string(),
            confidence: confidence.to_string(),
            last_verified: last_verified.to_string(),
            decision: (!decision.is_empty()).then(|| decision.to_string()),
        },
        body,
        path: path.to_path_buf(),
    })
}

fn unquote(v: &str) -> String {
    match v.strip_prefix('"').and_then(|r| r.strip_suffix('"')) {
        Some(inner) => inner.to_string(),
        None => v.to_string(),
    }
}

fn list_items(v: &str) -> Vec<String> {
    let inner = v.strip_prefix('[').unwrap_or(v);
    let inner = inner.strip_suffix(']').unwrap_or(inner);
    inner
        .split(',')
        .map(|s| s.trim().trim_matches('"').to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

fn is_kebab(id: &str) -> bool {
    let mut chars = id.chars();
    let first_ok = chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    first_ok && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn is_last_verified(v: &str) -> bool {
    let Some((date, sha)) = v.split_once('@') else {
        return false;
    };
    let b = date.as_bytes();
    let date_ok = b.len() == 10
        && b.iter().enumerate().all(|(i, c)| match i {
            4 | 7 => *c == b'-',
            _ => c.is_ascii_digit(),
        });
    date_ok
        && (7..=40).contains(&sha.len())
        && sha
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn is_adr_stem(stem: &str) -> bool {
    let Some(rest) = stem.strip_prefix("ADR-") else {
        return false;
    };
    let Some((num, slug)) = rest.split_once('-') else {
        return false;
    };
    num.len() == 4
        && num.bytes().all(|c| c.is_ascii_digit())
        && !slug.is_empty()
        && slug
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}
