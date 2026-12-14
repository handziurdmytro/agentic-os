#![forbid(unsafe_code)]

pub mod instructions;

use std::collections::{BTreeSet, HashMap};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use aos_core::{BoxFuture, TaskNode};
use aos_kb::KnowledgeBase;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("token count failed: {0}")]
    Count(String),
    #[error(transparent)]
    Kb(#[from] aos_kb::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

pub const CONTEXT_HEADER: &str =
    "Context (read-only excerpts gathered for this node; files may have changed since):";

pub const KB_SEARCH_HITS: usize = 3;

pub const SLICE_RADIUS: usize = 20;

pub const MAX_WHOLE_FILE_BYTES: u64 = 256 * 1024;

pub const MAX_READ_BYTES: u64 = 4 * 1024 * 1024;

pub const INSTRUCTIONS_SOURCE_PREFIX: &str = "instructions:";

pub const DROPPED_RULES_SOURCE: &str = "instructions:dropped";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextItem {
    pub source: String,
    pub text: String,
    pub tokens: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextPack {
    pub items: Vec<ContextItem>,
    pub tokens: u64,
}

pub fn render_item(source: &str, text: &str) -> String {
    format!("=== {source}\n{text}\n")
}

impl ContextPack {
    pub fn render(&self) -> String {
        let mut out = format!("{CONTEXT_HEADER}\n\n");
        for item in &self.items {
            out.push_str(&render_item(&item.source, &item.text));
            out.push('\n');
        }
        out
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ContextQuery<'a> {
    pub node: &'a TaskNode,
    pub request_text: &'a str,
    pub workdir: &'a Path,
    pub model: &'a str,
}

pub trait TokenCounter: Send + Sync {
    fn count<'a>(&'a self, model: &'a str, text: &'a str) -> BoxFuture<'a, Result<u64>>;
}

pub trait ContextAssembler: Send + Sync {
    fn assemble<'a>(
        &'a self,
        query: ContextQuery<'a>,
        budget_tokens: u64,
    ) -> BoxFuture<'a, Result<ContextPack>>;
}

enum Candidate {
    Kb { source: String, text: String },
    File { path: String, content: String },
}

type CountKey = (String, [u8; 32]);

pub struct PackAssembler {
    kb: Arc<dyn KnowledgeBase>,
    counter: Arc<dyn TokenCounter>,
    counts: Mutex<HashMap<CountKey, u64>>,
}

impl PackAssembler {
    pub fn new(kb: Arc<dyn KnowledgeBase>, counter: Arc<dyn TokenCounter>) -> Self {
        Self {
            kb,
            counter,
            counts: Mutex::new(HashMap::new()),
        }
    }

    async fn count(&self, model: &str, text: &str) -> Result<u64> {
        let key = (model.to_owned(), Sha256::digest(text.as_bytes()).into());
        if let Some(n) = self.cached(&key) {
            return Ok(n);
        }
        let n = self.counter.count(model, text).await?;
        self.counts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key, n);
        Ok(n)
    }

    fn cached(&self, key: &CountKey) -> Option<u64> {
        self.counts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(key)
            .copied()
    }

    async fn kb_candidates(&self, node: &TaskNode) -> Result<Vec<Candidate>> {
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        for id in &node.kb_refs {
            if seen.contains(id) {
                continue;
            }
            if let Some(entry) = self.kb.get(id).await? {
                seen.insert(id.clone());
                out.push(kb_candidate(&entry));
            }
        }
        let query = format!("{} {}", node.title, node.goal);
        let hits = self
            .kb
            .search(&query, KB_SEARCH_HITS + node.kb_refs.len())
            .await?;
        let mut added = 0;
        for hit in hits {
            if added == KB_SEARCH_HITS {
                break;
            }
            if seen.contains(&hit.id) {
                continue;
            }
            if let Some(entry) = self.kb.get(&hit.id).await? {
                seen.insert(hit.id.clone());
                out.push(kb_candidate(&entry));
                added += 1;
            }
        }
        Ok(out)
    }

    pub async fn build(&self, query: ContextQuery<'_>, budget: u64) -> Result<ContextPack> {
        let mut pack = ContextPack::default();
        self.add_instructions(&mut pack, &query, budget).await?;
        let mut candidates = self.kb_candidates(query.node).await?;
        candidates.extend(file_candidates(query.workdir, &query.node.scope.read));
        let idents = goal_identifiers(query.node);
        for candidate in candidates {
            if pack.tokens >= budget {
                break;
            }
            match candidate {
                Candidate::Kb { source, text } => {
                    self.offer(&mut pack, query.model, budget, source, text)
                        .await?;
                }
                Candidate::File { path, content } => {
                    let lines: Vec<&str> = content.lines().collect();
                    if content.len() as u64 <= MAX_WHOLE_FILE_BYTES {
                        let text = numbered(&lines, 1, lines.len());
                        let source = path.clone();
                        if self
                            .offer(&mut pack, query.model, budget, source, text)
                            .await?
                        {
                            continue;
                        }
                    }
                    for (start, end) in slices(&lines, &idents) {
                        if pack.tokens >= budget {
                            break;
                        }
                        let text = numbered(&lines, start, end);
                        let source = format!("{path}:{start}-{end}");
                        self.offer(&mut pack, query.model, budget, source, text)
                            .await?;
                    }
                }
            }
        }
        Ok(pack)
    }

    async fn add_instructions(
        &self,
        pack: &mut ContextPack,
        query: &ContextQuery<'_>,
        budget: u64,
    ) -> Result<()> {
        let scope = &query.node.scope;
        let found = instructions::load(query.workdir, &scope.write, &scope.read);
        let cap = budget / 2;
        let mut dropped = Vec::new();
        for item in found {
            let source = format!("{INSTRUCTIONS_SOURCE_PREFIX}{}", item.path);
            if !item.root && !dropped.is_empty() {
                dropped.push(item.path);
                continue;
            }
            let limit = if item.root { budget } else { cap };
            let tokens = self
                .count(query.model, &render_item(&source, &item.text))
                .await?;
            if pack.tokens.saturating_add(tokens) > limit {
                if !item.root {
                    dropped.push(item.path);
                }
                continue;
            }
            pack.tokens += tokens;
            pack.items.push(ContextItem {
                source,
                text: item.text,
                tokens,
            });
        }
        if !dropped.is_empty() {
            let text = format!(
                "Rules omitted to fit the instruction budget: {}",
                dropped.join(", ")
            );
            self.offer(
                pack,
                query.model,
                budget,
                DROPPED_RULES_SOURCE.to_owned(),
                text,
            )
            .await?;
        }
        Ok(())
    }

    async fn offer(
        &self,
        pack: &mut ContextPack,
        model: &str,
        budget: u64,
        source: String,
        text: String,
    ) -> Result<bool> {
        let tokens = self.count(model, &render_item(&source, &text)).await?;
        if pack.tokens.saturating_add(tokens) > budget {
            return Ok(false);
        }
        pack.tokens += tokens;
        pack.items.push(ContextItem {
            source,
            text,
            tokens,
        });
        Ok(true)
    }
}

impl ContextAssembler for PackAssembler {
    fn assemble<'a>(
        &'a self,
        query: ContextQuery<'a>,
        budget_tokens: u64,
    ) -> BoxFuture<'a, Result<ContextPack>> {
        Box::pin(self.build(query, budget_tokens))
    }
}

fn kb_candidate(entry: &aos_kb::Entry) -> Candidate {
    Candidate::Kb {
        source: format!("kb:{}", entry.frontmatter.id),
        text: format!(
            "{}\n\n{}",
            entry.frontmatter.summary.trim(),
            entry.body.trim()
        ),
    }
}

pub fn resolve_read_path(root: &Path, rel: &str) -> Option<PathBuf> {
    let p = Path::new(rel);
    let safe = !rel.trim().is_empty()
        && !p.is_absolute()
        && p.components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
    if !safe {
        return None;
    }
    let full = root.join(p).canonicalize().ok()?;
    (full.starts_with(root) && full.is_file()).then_some(full)
}

fn file_candidates(workdir: &Path, read: &[String]) -> Vec<Candidate> {
    let Ok(root) = workdir.canonicalize() else {
        return Vec::new();
    };
    let paths: BTreeSet<&str> = read.iter().map(String::as_str).collect();
    let mut out = Vec::new();
    for rel in paths {
        let Some(full) = resolve_read_path(&root, rel) else {
            continue;
        };
        let too_big = std::fs::metadata(&full).map_or(true, |m| m.len() > MAX_READ_BYTES);
        if too_big {
            continue;
        }
        let Ok(content) = std::fs::read_to_string(&full) else {
            continue;
        };
        out.push(Candidate::File {
            path: rel.to_owned(),
            content,
        });
    }
    out
}

pub fn identifiers(text: &str) -> BTreeSet<&str> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .map(|w| w.trim_start_matches(|c: char| c.is_ascii_digit()))
        .filter(|w| w.len() >= 4)
        .collect()
}

fn goal_identifiers(node: &TaskNode) -> BTreeSet<String> {
    let mut out: BTreeSet<String> = identifiers(&node.goal)
        .into_iter()
        .map(str::to_owned)
        .collect();
    for a in &node.acceptance {
        out.extend(identifiers(a).into_iter().map(str::to_owned));
    }
    out
}

pub fn slices(lines: &[&str], idents: &BTreeSet<String>) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if !identifiers(line).iter().any(|w| idents.contains(*w)) {
            continue;
        }
        let n = i + 1;
        let start = n.saturating_sub(SLICE_RADIUS).max(1);
        let end = (n + SLICE_RADIUS).min(lines.len());
        match out.last_mut() {
            Some(last) if start <= last.1 + 1 => last.1 = last.1.max(end),
            _ => out.push((start, end)),
        }
    }
    out
}

fn numbered(lines: &[&str], start: usize, end: usize) -> String {
    let mut out = String::new();
    for n in start..=end {
        let Some(line) = lines.get(n.wrapping_sub(1)) else {
            continue;
        };
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&format!("{n}\t{line}"));
    }
    out
}

#[cfg(test)]
mod tests;
