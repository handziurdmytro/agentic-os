//! # aos-kb
//!
//! Single responsibility: read, search and update the knowledge base — markdown files with strict
//! YAML frontmatter under `kb/` (format: kb/README.md), indexed with tantivy (kb/decisions/ADR-0005).
//!
//! Invariants: the on-disk format is the one the dev harness uses (`scripts/kb-lint.sh` accepts
//! every file aos-kb writes); writes go through propose → commit so a librarian can review them.
#![forbid(unsafe_code)]

use aos_core::BoxFuture;
use serde::{Deserialize, Serialize};

/// Errors of aos-kb.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The operation is not implemented yet (M0 stub).
    #[error("not implemented yet: {0}")]
    Unimplemented(&'static str),
}

/// Result alias for aos-kb.
pub type Result<T> = std::result::Result<T, Error>;

/// Entry type (frontmatter `type`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EntryType {
    /// Architecture decision record.
    Adr,
    /// Crate card.
    Module,
    /// How we do X.
    Pattern,
    /// Symptom → cause → fix.
    Gotcha,
    /// Architecture overview or invariants.
    Architecture,
    /// Glossary.
    Glossary,
}

/// Frontmatter of one entry. Invariant: every field is present (kb-lint enforces it); `id` is
/// stable kebab-case and equals the lowercased file stem.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Frontmatter {
    /// Stable id.
    pub id: String,
    /// Entry type.
    #[serde(rename = "type")]
    pub entry_type: EntryType,
    /// Title.
    pub title: String,
    /// ≤200 chars; goes into INDEX.md.
    pub summary: String,
    /// Tags.
    pub tags: Vec<String>,
    /// Related entry ids.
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

/// A search hit. Invariant: `score` is comparable only within one result list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KbHit {
    /// Entry id.
    pub id: String,
    /// Entry summary.
    pub summary: String,
    /// Relevance score.
    pub score: f32,
}

/// A proposed new or updated entry. Invariant: `markdown` is a complete file (frontmatter + body).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KbProposal {
    /// Repo-relative path under kb/.
    pub path: String,
    /// Full file content.
    pub markdown: String,
}

/// The knowledge base seam.
pub trait KnowledgeBase: Send + Sync {
    /// Full-text search over entries.
    fn search<'a>(&'a self, query: &'a str, limit: usize) -> BoxFuture<'a, Result<Vec<KbHit>>>;
    /// Validates and stages a proposal; returns a proposal id.
    fn propose(&self, proposal: KbProposal) -> BoxFuture<'_, Result<String>>;
    /// Writes a staged proposal and reindexes.
    fn commit<'a>(&'a self, proposal_id: &'a str) -> BoxFuture<'a, Result<()>>;
}
