//! File tools: `read_file`, `write_file`, `edit_file` with a staleness check.
//!
//! Invariants: every path goes through [`crate::path::resolve`]; a failure caused by the model's
//! input is an `is_error` output, never `Err`. Writes never follow a symlink at the final path
//! component: the content goes to a temp file in the same directory and is renamed over the
//! target (rename replaces a link instead of following it), and a symlink target is refused.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use aos_core::BoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::path::resolve;
use crate::tracker::Staleness;
use crate::{ReadTracker, Result, Risk, Tool, ToolContext, ToolOutput, ToolSpec};

const MAX_FILE_BYTES: u64 = 10 * 1024 * 1024;
const BINARY_SNIFF_BYTES: usize = 8 * 1024;
const MAX_LINE_CHARS: usize = 2000;
const DEFAULT_LIMIT: usize = 2000;

/// Outcome of the blocking part of a tool: success text or a model-facing error message.
type Outcome = std::result::Result<String, String>;

fn to_output(o: Outcome) -> ToolOutput {
    match o {
        Ok(content) => ToolOutput {
            content,
            is_error: false,
        },
        Err(content) => ToolOutput {
            content,
            is_error: true,
        },
    }
}

async fn run_blocking<F>(f: F) -> Result<ToolOutput>
where
    F: FnOnce() -> Outcome + Send + 'static,
{
    match tokio::task::spawn_blocking(f).await {
        Ok(o) => Ok(to_output(o)),
        Err(_) => Err(crate::Error::Io {
            op: "spawn_blocking",
            kind: std::io::ErrorKind::Other,
        }),
    }
}

fn parse<T: for<'de> Deserialize<'de>>(input: Value) -> std::result::Result<T, String> {
    serde_json::from_value(input).map_err(|e| format!("invalid input: {e}"))
}

fn resolve_path(root: &Path, requested: &str) -> std::result::Result<PathBuf, String> {
    resolve(root, requested).map_err(|e| format!("{requested}: {e}"))
}

fn io_msg(op: &str, path: &str, e: &std::io::Error) -> String {
    format!("{op} {path}: {:?}", e.kind())
}

/// Read a regular file for a write/edit: refuses non-files and files over the size cap.
fn read_existing(path: &Path, shown: &str) -> std::result::Result<Vec<u8>, String> {
    let meta = std::fs::metadata(path).map_err(|e| io_msg("cannot stat", shown, &e))?;
    if !meta.is_file() {
        return Err(format!("{shown} is not a regular file"));
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err(format!("{shown} is larger than 10 MiB"));
    }
    std::fs::read(path).map_err(|e| io_msg("cannot read", shown, &e))
}

fn staleness_msg(s: Staleness) -> &'static str {
    match s {
        Staleness::NotRead => "read_file it first",
        Staleness::Changed => "file changed since it was read; read it again",
    }
}

fn refuse_symlink(path: &Path, shown: &str) -> std::result::Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => Err(format!(
            "{shown} is a symlink; refusing to write through it"
        )),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(io_msg("cannot stat", shown, &e)),
    }
}

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Write `bytes` to `path` without following a symlink at the final component.
fn atomic_write(path: &Path, shown: &str, bytes: &[u8]) -> std::result::Result<(), String> {
    refuse_symlink(path, shown)?;
    let parent = path
        .parent()
        .ok_or_else(|| format!("{shown} has no parent directory"))?;
    let name = path
        .file_name()
        .ok_or_else(|| format!("{shown} has no file name"))?
        .to_string_lossy();
    let n = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".{name}.aos-tmp-{}-{n}", std::process::id()));
    let existing_perms = std::fs::metadata(path).ok().map(|m| m.permissions());
    let res = (|| -> std::result::Result<(), String> {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| io_msg("cannot create temp file for", shown, &e))?;
        f.write_all(bytes)
            .map_err(|e| io_msg("cannot write", shown, &e))?;
        drop(f);
        if let Some(p) = existing_perms {
            std::fs::set_permissions(&tmp, p).map_err(|e| io_msg("cannot chmod", shown, &e))?;
        }
        // Re-check right before the rename; rename replaces a link rather than following it.
        refuse_symlink(path, shown)?;
        std::fs::rename(&tmp, path).map_err(|e| io_msg("cannot replace", shown, &e))
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res
}

fn spec(name: &str, description: &str, schema: Value, risk: Risk) -> ToolSpec {
    ToolSpec {
        name: name.to_string(),
        description: description.to_string(),
        input_schema: schema,
        risk,
    }
}

// ---------------------------------------------------------------- read_file

/// `read_file`: numbered lines of a text file; records the file's digest for the staleness check.
#[derive(Debug, Clone)]
pub struct ReadFile {
    tracker: Arc<ReadTracker>,
}

impl ReadFile {
    /// Build the tool over a shared tracker.
    pub fn new(tracker: Arc<ReadTracker>) -> Self {
        Self { tracker }
    }
}

#[derive(Deserialize)]
struct ReadInput {
    path: String,
    offset: Option<u64>,
    limit: Option<u64>,
}

fn do_read(root: &Path, tracker: &ReadTracker, inp: ReadInput) -> Outcome {
    let path = resolve_path(root, &inp.path)?;
    let meta = std::fs::metadata(&path).map_err(|e| io_msg("cannot stat", &inp.path, &e))?;
    if !meta.is_file() {
        return Err(format!("{} is not a regular file", inp.path));
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err(format!("{} is larger than 10 MiB", inp.path));
    }
    let bytes = std::fs::read(&path).map_err(|e| io_msg("cannot read", &inp.path, &e))?;
    if bytes.iter().take(BINARY_SNIFF_BYTES).any(|b| *b == 0) {
        return Err(format!("{} looks like a binary file", inp.path));
    }
    tracker.record(&path, &bytes);
    let text = String::from_utf8_lossy(&bytes);
    let offset = usize::try_from(inp.offset.unwrap_or(1).max(1)).unwrap_or(usize::MAX);
    let limit =
        usize::try_from(inp.limit.unwrap_or(DEFAULT_LIMIT as u64).max(1)).unwrap_or(usize::MAX);
    let mut out = String::new();
    let mut total = 0usize;
    let mut shown = 0usize;
    for (i, line) in text.lines().enumerate() {
        total = i + 1;
        let n = i + 1;
        if n < offset || shown >= limit {
            continue;
        }
        shown += 1;
        out.push_str(&format!("{n:>6}\t"));
        if line.chars().count() > MAX_LINE_CHARS {
            out.extend(line.chars().take(MAX_LINE_CHARS));
            out.push_str(" [line truncated]");
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    let last_shown = offset.saturating_add(shown).saturating_sub(1);
    if total > last_shown && shown > 0 {
        out.push_str(&format!(
            "[{} more lines; continue with offset {}]\n",
            total - last_shown,
            last_shown + 1
        ));
    } else if shown == 0 && total > 0 {
        out.push_str(&format!(
            "[offset {offset} is past the end; file has {total} lines]\n"
        ));
    }
    Ok(out)
}

impl Tool for ReadFile {
    fn spec(&self) -> ToolSpec {
        spec(
            "read_file",
            "Read a text file. Lines are numbered; use offset/limit to page. Required before \
             edit_file or write_file on an existing file.",
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["path"],
                "properties": {
                    "path": {"type": "string", "description": "File path, relative to the workspace root."},
                    "offset": {"type": "integer", "description": "1-based first line to return."},
                    "limit": {"type": "integer", "description": "Maximum number of lines (default 2000)."}
                }
            }),
            Risk::ReadOnly,
        )
    }

    fn execute<'a>(
        &'a self,
        ctx: &'a ToolContext,
        input: Value,
    ) -> BoxFuture<'a, Result<ToolOutput>> {
        let root = ctx.root.clone();
        let tracker = Arc::clone(&self.tracker);
        Box::pin(async move {
            let inp: ReadInput = match parse(input) {
                Ok(i) => i,
                Err(m) => return Ok(to_output(Err(m))),
            };
            run_blocking(move || do_read(&root, &tracker, inp)).await
        })
    }
}

// --------------------------------------------------------------- write_file

/// `write_file`: create or overwrite a file; an existing file must have been read and unchanged.
#[derive(Debug, Clone)]
pub struct WriteFile {
    tracker: Arc<ReadTracker>,
}

impl WriteFile {
    /// Build the tool over a shared tracker.
    pub fn new(tracker: Arc<ReadTracker>) -> Self {
        Self { tracker }
    }
}

#[derive(Deserialize)]
struct WriteInput {
    path: String,
    content: String,
}

fn do_write(root: &Path, tracker: &ReadTracker, inp: WriteInput) -> Outcome {
    let path = resolve_path(root, &inp.path)?;
    refuse_symlink(&path, &inp.path)?;
    if std::fs::symlink_metadata(&path).is_ok() {
        let current = read_existing(&path, &inp.path)?;
        tracker
            .check(&path, &current)
            .map_err(|s| staleness_msg(s).to_string())?;
    } else if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| io_msg("cannot create dirs for", &inp.path, &e))?;
    }
    atomic_write(&path, &inp.path, inp.content.as_bytes())?;
    tracker.record(&path, inp.content.as_bytes());
    Ok(format!("wrote {} ({} bytes)", inp.path, inp.content.len()))
}

impl Tool for WriteFile {
    fn spec(&self) -> ToolSpec {
        spec(
            "write_file",
            "Create a file or replace an existing one with the full content. An existing file \
             must be read with read_file first and unchanged since.",
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["path", "content"],
                "properties": {
                    "path": {"type": "string", "description": "File path, relative to the workspace root."},
                    "content": {"type": "string", "description": "The full new file content."}
                }
            }),
            Risk::Reversible,
        )
    }

    fn execute<'a>(
        &'a self,
        ctx: &'a ToolContext,
        input: Value,
    ) -> BoxFuture<'a, Result<ToolOutput>> {
        let root = ctx.root.clone();
        let tracker = Arc::clone(&self.tracker);
        Box::pin(async move {
            let inp: WriteInput = match parse(input) {
                Ok(i) => i,
                Err(m) => return Ok(to_output(Err(m))),
            };
            run_blocking(move || do_write(&root, &tracker, inp)).await
        })
    }
}

// ---------------------------------------------------------------- edit_file

/// `edit_file`: exact string replacement in a file that was read and is unchanged since.
#[derive(Debug, Clone)]
pub struct EditFile {
    tracker: Arc<ReadTracker>,
}

impl EditFile {
    /// Build the tool over a shared tracker.
    pub fn new(tracker: Arc<ReadTracker>) -> Self {
        Self { tracker }
    }
}

#[derive(Deserialize)]
struct EditInput {
    path: String,
    old_string: String,
    new_string: String,
    #[serde(default)]
    replace_all: bool,
}

fn do_edit(root: &Path, tracker: &ReadTracker, inp: EditInput) -> Outcome {
    if inp.old_string.is_empty() {
        return Err("old_string must not be empty".into());
    }
    if inp.old_string == inp.new_string {
        return Err("old_string and new_string are identical".into());
    }
    let path = resolve_path(root, &inp.path)?;
    refuse_symlink(&path, &inp.path)?;
    let current = read_existing(&path, &inp.path)?;
    tracker
        .check(&path, &current)
        .map_err(|s| staleness_msg(s).to_string())?;
    let text =
        String::from_utf8(current).map_err(|_| format!("{} is not valid UTF-8", inp.path))?;
    let n = text.matches(&inp.old_string).count();
    if n == 0 {
        return Err("old_string not found".into());
    }
    if n > 1 && !inp.replace_all {
        return Err(format!("found {n} matches; add context or set replace_all"));
    }
    let updated = if inp.replace_all {
        text.replace(&inp.old_string, &inp.new_string)
    } else {
        text.replacen(&inp.old_string, &inp.new_string, 1)
    };
    atomic_write(&path, &inp.path, updated.as_bytes())?;
    tracker.record(&path, updated.as_bytes());
    let done = if inp.replace_all { n } else { 1 };
    Ok(format!("edited {}: {done} replacement(s)", inp.path))
}

impl Tool for EditFile {
    fn spec(&self) -> ToolSpec {
        spec(
            "edit_file",
            "Replace an exact string in a file. The file must be read with read_file first and \
             unchanged since. old_string must match exactly once unless replace_all is set.",
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["path", "old_string", "new_string"],
                "properties": {
                    "path": {"type": "string", "description": "File path, relative to the workspace root."},
                    "old_string": {"type": "string", "description": "Exact text to replace; non-empty."},
                    "new_string": {"type": "string", "description": "Replacement text; differs from old_string."},
                    "replace_all": {"type": "boolean", "description": "Replace every match (default false)."}
                }
            }),
            Risk::Reversible,
        )
    }

    fn execute<'a>(
        &'a self,
        ctx: &'a ToolContext,
        input: Value,
    ) -> BoxFuture<'a, Result<ToolOutput>> {
        let root = ctx.root.clone();
        let tracker = Arc::clone(&self.tracker);
        Box::pin(async move {
            let inp: EditInput = match parse(input) {
                Ok(i) => i,
                Err(m) => return Ok(to_output(Err(m))),
            };
            run_blocking(move || do_edit(&root, &tracker, inp)).await
        })
    }
}
