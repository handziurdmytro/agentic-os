#![forbid(unsafe_code)]

use aos_core::BoxFuture;
use serde::{Deserialize, Serialize};

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("not implemented yet: {0}")]
    Unimplemented(&'static str),
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EntryType {
    Adr,
    Module,
    Pattern,
    /// Body format: symptom → cause → fix.
    Gotcha,
    Architecture,
    Glossary,
}

/// Invariant: every field is present (scripts/kb-lint.sh enforces it); `id` is stable kebab-case
/// and equals the lowercased file stem (unchecked).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Frontmatter {
    pub id: String,
    #[serde(rename = "type")]
    pub entry_type: EntryType,
    pub title: String,
    /// ≤200 chars; goes into INDEX.md.
    pub summary: String,
    pub tags: Vec<String>,
    pub related: Vec<String>,
    /// Paths, path::symbol, tests, commits, card ids.
    pub sources: Vec<String>,
    /// draft | active | deprecated | superseded.
    pub status: String,
    /// verified | inferred.
    pub confidence: String,
    /// `YYYY-MM-DD@short-sha`.
    pub last_verified: String,
}

/// Invariant: `score` is comparable only within one result list (unchecked).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KbHit {
    pub id: String,
    pub summary: String,
    pub score: f32,
}

/// Invariant: `markdown` is a complete file (frontmatter + body) that scripts/kb-lint.sh accepts
/// (unchecked).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KbProposal {
    /// Repo-relative path under kb/.
    pub path: String,
    pub markdown: String,
}

/// Writes go through `propose`, then `commit`, so a librarian can review them (unchecked).
pub trait KnowledgeBase: Send + Sync {
    fn search<'a>(&'a self, query: &'a str, limit: usize) -> BoxFuture<'a, Result<Vec<KbHit>>>;
    /// Validates and stages a proposal; returns a proposal id (unchecked).
    fn propose(&self, proposal: KbProposal) -> BoxFuture<'_, Result<String>>;
    fn commit<'a>(&'a self, proposal_id: &'a str) -> BoxFuture<'a, Result<()>>;
}
