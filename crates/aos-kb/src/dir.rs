use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use aos_core::BoxFuture;
use serde::{Deserialize, Serialize};
use tantivy::collector::TopDocs;
use tantivy::query::QueryParser;
use tantivy::schema::{Field, STORED, STRING, Schema, TEXT, Value};
use tantivy::{Index, IndexReader, ReloadPolicy, TantivyDocument, doc};

use crate::{Entry, Error, Frontmatter, KbHit, KbProposal, KnowledgeBase, Result, parse_entry};

const WRITER_HEAP_BYTES: usize = 15_000_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KbRoot {
    pub path: PathBuf,
    pub writable: bool,
}

struct Staged {
    path: PathBuf,
    markdown: String,
    entry: Entry,
}

struct Search {
    reader: IndexReader,
    parser: QueryParser,
    id: Field,
}

struct State {
    entries: BTreeMap<String, Entry>,
    search: Search,
}

pub struct DirKb {
    roots: Vec<KbRoot>,
    state: Mutex<State>,
    staged: Mutex<HashMap<String, Staged>>,
    next_proposal: AtomicU64,
}

impl DirKb {
    pub fn open(roots: Vec<KbRoot>) -> Result<Self> {
        let mut entries: BTreeMap<String, Entry> = BTreeMap::new();
        for root in &roots {
            let mut files = Vec::new();
            collect(&root.path, &root.path, &mut files)?;
            files.sort();
            for file in files {
                let text = fs::read_to_string(&file).map_err(|source| Error::Io {
                    path: file.clone(),
                    source,
                })?;
                let entry = parse_entry(&file, &text)?;
                if let Some(first) = entries.get(&entry.frontmatter.id) {
                    return Err(Error::DuplicateId {
                        id: entry.frontmatter.id.clone(),
                        first: first.path.clone(),
                        second: file,
                    });
                }
                entries.insert(entry.frontmatter.id.clone(), entry);
            }
        }
        let search = build_search(&entries)?;
        Ok(Self {
            roots,
            state: Mutex::new(State { entries, search }),
            staged: Mutex::new(HashMap::new()),
            next_proposal: AtomicU64::new(1),
        })
    }

    pub fn get_entry(&self, id: &str) -> Option<Entry> {
        lock(&self.state).entries.get(id).cloned()
    }

    pub fn root_of(&self, id: &str) -> Option<&KbRoot> {
        let path = lock(&self.state).entries.get(id)?.path.clone();
        self.roots.iter().find(|r| path.starts_with(&r.path))
    }

    pub fn list_entries(&self) -> Vec<Frontmatter> {
        lock(&self.state)
            .entries
            .values()
            .map(|e| e.frontmatter.clone())
            .collect()
    }

    pub fn search_hits(&self, query: &str, limit: usize) -> Result<Vec<KbHit>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let state = lock(&self.state);
        let search = &state.search;
        let query = match search.parser.parse_query(query) {
            Ok(q) => q,
            Err(_) => {
                let plain = plain_terms(query);
                if plain.is_empty() {
                    return Ok(Vec::new());
                }
                match search.parser.parse_query(&plain) {
                    Ok(q) => q,
                    Err(_) => return Ok(Vec::new()),
                }
            }
        };
        let searcher = search.reader.searcher();
        let top = searcher
            .search(&query, &TopDocs::with_limit(limit).order_by_score())
            .map_err(index_err)?;
        let mut hits = Vec::with_capacity(top.len());
        for (score, address) in top {
            let doc: TantivyDocument = searcher.doc(address).map_err(index_err)?;
            let Some(id) = doc.get_first(search.id).and_then(|v| v.as_str()) else {
                continue;
            };
            if let Some(entry) = state.entries.get(id) {
                hits.push(KbHit {
                    id: id.to_string(),
                    summary: entry.frontmatter.summary.clone(),
                    score,
                });
            }
        }
        Ok(hits)
    }

    pub fn stage(&self, proposal: &KbProposal) -> Result<String> {
        let requested = PathBuf::from(&proposal.path);
        let path = self.resolve_writable(&requested)?;
        let entry = parse_entry(&path, &proposal.markdown)?;
        self.check_id_free(&entry)?;
        let id = format!(
            "prop-{}",
            self.next_proposal.fetch_add(1, Ordering::Relaxed)
        );
        lock(&self.staged).insert(
            id.clone(),
            Staged {
                path,
                markdown: proposal.markdown.clone(),
                entry,
            },
        );
        Ok(id)
    }

    pub fn commit_proposal(&self, proposal_id: &str) -> Result<()> {
        let staged = lock(&self.staged)
            .remove(proposal_id)
            .ok_or_else(|| Error::UnknownProposal(proposal_id.to_string()))?;
        self.check_id_free(&staged.entry)?;
        write_atomic(&staged.path, &staged.markdown)?;
        let mut state = lock(&self.state);
        state
            .entries
            .insert(staged.entry.frontmatter.id.clone(), staged.entry);
        state.search = build_search(&state.entries)?;
        Ok(())
    }

    fn check_id_free(&self, entry: &Entry) -> Result<()> {
        let state = lock(&self.state);
        match state.entries.get(&entry.frontmatter.id) {
            Some(existing) if existing.path != entry.path => Err(Error::DuplicateId {
                id: entry.frontmatter.id.clone(),
                first: existing.path.clone(),
                second: entry.path.clone(),
            }),
            _ => Ok(()),
        }
    }

    fn resolve_writable(&self, requested: &Path) -> Result<PathBuf> {
        if requested
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
        {
            return Err(Error::NotAnEntryPath {
                path: requested.to_path_buf(),
                reason: "relative components are not allowed",
            });
        }
        let mut read_only_match = false;
        let mut found: Option<(PathBuf, PathBuf)> = None;
        for root in &self.roots {
            let Some(abs) = candidate(root, requested) else {
                continue;
            };
            if !root.writable {
                read_only_match = true;
                continue;
            }
            found = Some((root.path.clone(), abs));
            break;
        }
        let Some((root, abs)) = found else {
            return Err(if read_only_match {
                Error::ReadOnlyRoot(requested.to_path_buf())
            } else {
                Error::OutsideRoots(requested.to_path_buf())
            });
        };
        let rel = abs.strip_prefix(&root).unwrap_or(&abs);
        if !is_entry_path(rel) {
            return Err(Error::NotAnEntryPath {
                path: requested.to_path_buf(),
                reason: "must be a .md file outside INDEX.md, README.md, _templates/ and journal/",
            });
        }
        Ok(abs)
    }
}

fn candidate(root: &KbRoot, requested: &Path) -> Option<PathBuf> {
    if requested.is_absolute() {
        return requested
            .starts_with(&root.path)
            .then(|| requested.to_path_buf());
    }
    let stripped = root
        .path
        .file_name()
        .and_then(|name| requested.strip_prefix(name).ok())
        .filter(|rest| !rest.as_os_str().is_empty());
    match stripped {
        Some(rest) => Some(root.path.join(rest)),
        None => Some(root.path.join(requested)),
    }
}

fn is_entry_path(rel: &Path) -> bool {
    if rel.extension().and_then(|e| e.to_str()) != Some("md") {
        return false;
    }
    let names: Vec<&str> = rel.iter().filter_map(|c| c.to_str()).collect();
    if names.iter().any(|n| *n == "_templates" || *n == "journal") {
        return false;
    }
    !(names.len() == 1 && (names[0] == "INDEX.md" || names[0] == "README.md"))
}

fn collect(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    let io = |source| Error::Io {
        path: dir.to_path_buf(),
        source,
    };
    for item in fs::read_dir(dir).map_err(io)? {
        let item = item.map_err(io)?;
        let path = item.path();
        if item.file_type().map_err(io)?.is_dir() {
            collect(root, &path, out)?;
        } else if path.strip_prefix(root).is_ok_and(is_entry_path) {
            out.push(path);
        }
    }
    Ok(())
}

fn write_atomic(path: &Path, markdown: &str) -> Result<()> {
    let io = |source| Error::Io {
        path: path.to_path_buf(),
        source,
    };
    let parent = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(parent).map_err(io)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(io)?;
    tmp.write_all(markdown.as_bytes()).map_err(io)?;
    tmp.as_file().sync_all().map_err(io)?;
    tmp.persist(path).map_err(|e| io(e.error))?;
    Ok(())
}

fn build_search(entries: &BTreeMap<String, Entry>) -> Result<Search> {
    let mut builder = Schema::builder();
    let id = builder.add_text_field("id", STRING | STORED);
    let title = builder.add_text_field("title", TEXT);
    let summary = builder.add_text_field("summary", TEXT);
    let tags = builder.add_text_field("tags", TEXT);
    let body = builder.add_text_field("body", TEXT);
    let index = Index::create_in_ram(builder.build());
    let mut writer = index
        .writer_with_num_threads(1, WRITER_HEAP_BYTES)
        .map_err(index_err)?;
    for entry in entries.values() {
        let fm = &entry.frontmatter;
        writer
            .add_document(doc!(
                id => fm.id.as_str(),
                title => fm.title.as_str(),
                summary => fm.summary.as_str(),
                tags => fm.tags.join(" "),
                body => entry.body.as_str(),
            ))
            .map_err(index_err)?;
    }
    writer.commit().map_err(index_err)?;
    let reader = index
        .reader_builder()
        .reload_policy(ReloadPolicy::Manual)
        .try_into()
        .map_err(index_err)?;
    let mut parser = QueryParser::for_index(&index, vec![title, summary, tags, body]);
    parser.set_field_boost(title, 3.0);
    parser.set_field_boost(tags, 2.0);
    parser.set_field_boost(summary, 2.0);
    Ok(Search { reader, parser, id })
}

fn plain_terms(query: &str) -> String {
    query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join(" ")
}

fn index_err(e: impl std::fmt::Display) -> Error {
    Error::Index(e.to_string())
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl KnowledgeBase for DirKb {
    fn search<'a>(&'a self, query: &'a str, limit: usize) -> BoxFuture<'a, Result<Vec<KbHit>>> {
        Box::pin(std::future::ready(self.search_hits(query, limit)))
    }

    fn get<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<Option<Entry>>> {
        Box::pin(std::future::ready(Ok(self.get_entry(id))))
    }

    fn list(&self) -> BoxFuture<'_, Result<Vec<Frontmatter>>> {
        Box::pin(std::future::ready(Ok(self.list_entries())))
    }

    fn propose(&self, proposal: KbProposal) -> BoxFuture<'_, Result<String>> {
        Box::pin(std::future::ready(self.stage(&proposal)))
    }

    fn commit<'a>(&'a self, proposal_id: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(std::future::ready(self.commit_proposal(proposal_id)))
    }
}
