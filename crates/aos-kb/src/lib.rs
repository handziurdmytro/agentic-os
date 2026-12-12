#![forbid(unsafe_code)]

mod dir;
mod parse;

use std::path::PathBuf;

use aos_core::BoxFuture;
use serde::{Deserialize, Serialize};

pub use dir::{DirKb, KbRoot};
pub use parse::parse_entry;

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("{}: {}", path.display(), problems.join("; "))]
    Invalid {
        path: PathBuf,
        problems: Vec<String>,
    },
    #[error("duplicate id '{id}': {first} and {second}", first = first.display(), second = second.display())]
    DuplicateId {
        id: String,
        first: PathBuf,
        second: PathBuf,
    },
    #[error("{}: path is under a read-only root", .0.display())]
    ReadOnlyRoot(PathBuf),
    #[error("{}: path is not under any root", .0.display())]
    OutsideRoots(PathBuf),
    #[error("{}: not an entry path: {reason}", path.display())]
    NotAnEntryPath { path: PathBuf, reason: &'static str },
    #[error("unknown proposal '{0}'")]
    UnknownProposal(String),
    #[error("{}: {source}", path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("index: {0}")]
    Index(String),
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EntryType {
    Adr,
    Module,
    Pattern,
    Gotcha,
    Architecture,
    Glossary,
}

impl EntryType {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "adr" => Self::Adr,
            "module" => Self::Module,
            "pattern" => Self::Pattern,
            "gotcha" => Self::Gotcha,
            "architecture" => Self::Architecture,
            "glossary" => Self::Glossary,
            _ => return None,
        })
    }

    pub fn max_lines(self) -> usize {
        match self {
            Self::Module | Self::Architecture => 120,
            Self::Pattern => 80,
            Self::Gotcha => 30,
            Self::Adr | Self::Glossary => 200,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Frontmatter {
    pub id: String,
    #[serde(rename = "type")]
    pub entry_type: EntryType,
    pub title: String,
    pub summary: String,
    pub tags: Vec<String>,
    pub related: Vec<String>,
    pub sources: Vec<String>,
    pub status: String,
    pub confidence: String,
    pub last_verified: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub frontmatter: Frontmatter,
    pub body: String,
    pub path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KbHit {
    pub id: String,
    pub summary: String,
    pub score: f32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KbProposal {
    pub path: String,
    pub markdown: String,
}

pub trait KnowledgeBase: Send + Sync {
    fn search<'a>(&'a self, query: &'a str, limit: usize) -> BoxFuture<'a, Result<Vec<KbHit>>>;
    fn get<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<Option<Entry>>>;
    fn list(&self) -> BoxFuture<'_, Result<Vec<Frontmatter>>>;
    fn propose(&self, proposal: KbProposal) -> BoxFuture<'_, Result<String>>;
    fn commit<'a>(&'a self, proposal_id: &'a str) -> BoxFuture<'a, Result<()>>;
}
