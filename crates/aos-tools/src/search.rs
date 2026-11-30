//! Search tools: `search` (regex over file contents) and `list_files`.
//!
//! Invariants: both are read-only; `path` goes through [`crate::path::resolve`]; the walk never
//! follows symlinks (so it cannot leave the root), honours `.gitignore`/`.ignore` without a git
//! repo, skips `.git`, and output is sorted by root-relative path so it is stable across runs.

use std::path::{Path, PathBuf};

use aos_core::BoxFuture;
use globset::{Glob, GlobMatcher};
use ignore::WalkBuilder;
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::path::resolve;
use crate::{Result, Risk, Tool, ToolContext, ToolOutput, ToolSpec};

const MAX_FILE_BYTES: u64 = 10 * 1024 * 1024;
const BINARY_SNIFF_BYTES: usize = 8 * 1024;
const MAX_LINE_CHARS: usize = 500;
const SEARCH_DEFAULT: u64 = 200;
const SEARCH_MAX: u64 = 1000;
const LIST_DEFAULT: u64 = 500;
const LIST_MAX: u64 = 5000;

type Outcome = std::result::Result<String, String>;

async fn run_blocking<F>(f: F) -> Result<ToolOutput>
where
    F: FnOnce() -> Outcome + Send + 'static,
{
    match tokio::task::spawn_blocking(f).await {
        Ok(Ok(content)) => Ok(ToolOutput {
            content,
            is_error: false,
        }),
        Ok(Err(content)) => Ok(ToolOutput {
            content,
            is_error: true,
        }),
        Err(_) => Err(crate::Error::Io {
            op: "spawn_blocking",
            kind: std::io::ErrorKind::Other,
        }),
    }
}

fn parse<T: for<'de> Deserialize<'de>>(input: Value) -> std::result::Result<T, String> {
    serde_json::from_value(input).map_err(|e| format!("invalid input: {e}"))
}

fn cap(requested: Option<u64>, default: u64, max: u64) -> usize {
    usize::try_from(requested.unwrap_or(default).clamp(1, max)).unwrap_or(usize::MAX)
}

fn glob_matcher(glob: Option<&str>) -> std::result::Result<Option<GlobMatcher>, String> {
    glob.map(|g| {
        Glob::new(g)
            .map(|g| g.compile_matcher())
            .map_err(|e| format!("invalid glob: {e}"))
    })
    .transpose()
}

/// Sorted `(absolute, root-relative)` regular files under `start`, filtered by `glob`.
fn collect_files(
    root: &Path,
    path: Option<&str>,
    glob: Option<&str>,
) -> std::result::Result<Vec<(PathBuf, String)>, String> {
    let shown = path.unwrap_or(".");
    let start = resolve(root, shown).map_err(|e| format!("{shown}: {e}"))?;
    let matcher = glob_matcher(glob)?;
    let mut builder = WalkBuilder::new(&start);
    builder
        .require_git(false)
        .hidden(false)
        .follow_links(false)
        .sort_by_file_name(|a, b| a.cmp(b))
        .filter_entry(|e| e.file_name() != ".git");
    let mut files = Vec::new();
    for entry in builder.build().flatten() {
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let Ok(rel) = entry.path().strip_prefix(root) else {
            continue;
        };
        let rel = rel.to_string_lossy().into_owned();
        if matcher.as_ref().is_some_and(|m| !m.is_match(&rel)) {
            continue;
        }
        files.push((entry.into_path(), rel));
    }
    files.sort_by(|a, b| a.1.cmp(&b.1));
    Ok(files)
}

fn spec(name: &str, description: &str, schema: Value) -> ToolSpec {
    ToolSpec {
        name: name.to_string(),
        description: description.to_string(),
        input_schema: schema,
        risk: Risk::ReadOnly,
    }
}

// ---------------------------------------------------------------- search

/// `search`: regex search over file contents, ignore-aware, sorted output.
#[derive(Debug, Clone, Default)]
pub struct Search;

impl Search {
    /// Build the tool.
    pub fn new() -> Self {
        Self
    }
}

#[derive(Deserialize)]
struct SearchInput {
    pattern: String,
    path: Option<String>,
    glob: Option<String>,
    max_results: Option<u64>,
}

fn do_search(root: &Path, inp: SearchInput) -> Outcome {
    let re = Regex::new(&inp.pattern).map_err(|e| format!("invalid regex: {e}"))?;
    let max = cap(inp.max_results, SEARCH_DEFAULT, SEARCH_MAX);
    let files = collect_files(root, inp.path.as_deref(), inp.glob.as_deref())?;
    let mut out = String::new();
    let mut count = 0usize;
    'files: for (abs, rel) in files {
        let Ok(meta) = std::fs::metadata(&abs) else {
            continue;
        };
        if meta.len() > MAX_FILE_BYTES {
            continue;
        }
        let Ok(bytes) = std::fs::read(&abs) else {
            continue;
        };
        if bytes.iter().take(BINARY_SNIFF_BYTES).any(|b| *b == 0) {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        for (i, line) in text.lines().enumerate() {
            if !re.is_match(line) {
                continue;
            }
            if count >= max {
                out.push_str(&format!("[truncated at {max} matches]\n"));
                break 'files;
            }
            count += 1;
            let shown: String = line.chars().take(MAX_LINE_CHARS).collect();
            out.push_str(&format!("{rel}:{}: {shown}\n", i + 1));
        }
    }
    if count == 0 {
        return Ok("no matches".to_string());
    }
    Ok(out)
}

impl Tool for Search {
    fn spec(&self) -> ToolSpec {
        spec(
            "search",
            "Regex search (Rust syntax) over file contents. Honours .gitignore. Output lines are \
             `path:line: text`, sorted by path then line.",
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["pattern"],
                "properties": {
                    "pattern": {"type": "string", "description": "Rust regex matched against each line."},
                    "path": {"type": "string", "description": "Directory or file to search, relative to the workspace root (default \".\")."},
                    "glob": {"type": "string", "description": "Glob filter on the root-relative file path, e.g. \"**/*.rs\"."},
                    "max_results": {"type": "integer", "description": "Maximum matches (default 200, at most 1000)."}
                }
            }),
        )
    }

    fn execute<'a>(
        &'a self,
        ctx: &'a ToolContext,
        input: Value,
    ) -> BoxFuture<'a, Result<ToolOutput>> {
        let root = ctx.root.clone();
        Box::pin(async move {
            match parse::<SearchInput>(input) {
                Ok(inp) => run_blocking(move || do_search(&root, inp)).await,
                Err(m) => Ok(ToolOutput {
                    content: m,
                    is_error: true,
                }),
            }
        })
    }
}

// ---------------------------------------------------------------- list_files

/// `list_files`: sorted root-relative file paths, ignore-aware.
#[derive(Debug, Clone, Default)]
pub struct ListFiles;

impl ListFiles {
    /// Build the tool.
    pub fn new() -> Self {
        Self
    }
}

#[derive(Deserialize)]
struct ListInput {
    path: Option<String>,
    glob: Option<String>,
    max_results: Option<u64>,
}

fn do_list(root: &Path, inp: ListInput) -> Outcome {
    let max = cap(inp.max_results, LIST_DEFAULT, LIST_MAX);
    let files = collect_files(root, inp.path.as_deref(), inp.glob.as_deref())?;
    if files.is_empty() {
        return Ok("no files".to_string());
    }
    let total = files.len();
    let mut out = String::new();
    for (_, rel) in files.iter().take(max) {
        out.push_str(rel);
        out.push('\n');
    }
    if total > max {
        out.push_str(&format!("[truncated at {max} matches]\n"));
    }
    Ok(out)
}

impl Tool for ListFiles {
    fn spec(&self) -> ToolSpec {
        spec(
            "list_files",
            "List files under a directory, sorted, as root-relative paths. Honours .gitignore.",
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "path": {"type": "string", "description": "Directory to list, relative to the workspace root (default \".\")."},
                    "glob": {"type": "string", "description": "Glob filter on the root-relative file path, e.g. \"**/*.rs\"."},
                    "max_results": {"type": "integer", "description": "Maximum files (default 500, at most 5000)."}
                }
            }),
        )
    }

    fn execute<'a>(
        &'a self,
        ctx: &'a ToolContext,
        input: Value,
    ) -> BoxFuture<'a, Result<ToolOutput>> {
        let root = ctx.root.clone();
        Box::pin(async move {
            match parse::<ListInput>(input) {
                Ok(inp) => run_blocking(move || do_list(&root, inp)).await,
                Err(m) => Ok(ToolOutput {
                    content: m,
                    is_error: true,
                }),
            }
        })
    }
}
