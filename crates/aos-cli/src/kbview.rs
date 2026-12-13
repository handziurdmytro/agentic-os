use std::io::Write;
use std::path::{Path, PathBuf};

use aos_kb::{DirKb, EntryType, KbRoot};
use serde::{Deserialize, Serialize};

use crate::app::{self, AppError};
use crate::args::{KbCommand, KbListArgs, KbSearchArgs};
use crate::context::learned_kb_dir;
use crate::stats::write_table;

const SUMMARY_WIDTH: usize = 80;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KbRootKind {
    Repo,
    Learned,
}

impl KbRootKind {
    fn label(self) -> &'static str {
        match self {
            KbRootKind::Repo => "repo",
            KbRootKind::Learned => "learned",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KbEntryRow {
    pub id: String,
    #[serde(rename = "type")]
    pub entry_type: EntryType,
    pub root: KbRootKind,
    pub status: String,
    pub last_verified: String,
    pub summary: String,
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KbListing {
    pub learned_dir: String,
    pub entries: Vec<KbEntryRow>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KbSearchRow {
    pub id: String,
    pub root: KbRootKind,
    pub summary: String,
    pub score: f32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KbEntryText {
    pub id: String,
    pub root: KbRootKind,
    pub path: String,
    pub markdown: String,
}

pub struct KbView {
    learned_dir: PathBuf,
    kb: DirKb,
    pub notes: Vec<String>,
}

fn state_dir(db: &Path) -> &Path {
    db.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

pub fn learned_dir_for(workdir: &Path, db: &Path) -> Result<PathBuf, AppError> {
    let canonical = app::canonical_workdir(workdir)?;
    app::check_db_outside(db, &canonical)?;
    Ok(learned_kb_dir(state_dir(db), &canonical))
}

impl KbView {
    pub fn open(workdir: &Path, db: &Path) -> Result<Self, AppError> {
        let learned_dir = learned_dir_for(workdir, db)?;
        let canonical = app::canonical_workdir(workdir)?;
        let mut notes = Vec::new();
        let repo = canonical.join("kb");
        let learned = learned_dir.is_dir().then(|| KbRoot {
            path: learned_dir.clone(),
            writable: false,
        });
        let mut roots = Vec::new();
        if repo.is_dir() {
            roots.push(KbRoot {
                path: repo.clone(),
                writable: false,
            });
        }
        roots.extend(learned.clone());
        let kb = match DirKb::open(roots) {
            Ok(kb) => kb,
            Err(e) if repo.is_dir() => {
                notes.push(format!("ignoring {}: {e}", repo.display()));
                DirKb::open(learned.into_iter().collect())?
            }
            Err(e) => return Err(e.into()),
        };
        Ok(Self {
            learned_dir,
            kb,
            notes,
        })
    }

    pub fn learned_dir(&self) -> &Path {
        &self.learned_dir
    }

    fn root_of(&self, id: &str) -> KbRootKind {
        match self.kb.root_of(id) {
            Some(r) if r.path == self.learned_dir => KbRootKind::Learned,
            _ => KbRootKind::Repo,
        }
    }

    pub fn listing(&self) -> KbListing {
        let mut entries: Vec<KbEntryRow> = self
            .kb
            .list_entries()
            .into_iter()
            .map(|f| KbEntryRow {
                root: self.root_of(&f.id),
                id: f.id,
                entry_type: f.entry_type,
                status: f.status,
                last_verified: f.last_verified,
                summary: f.summary,
                tags: f.tags,
            })
            .collect();
        entries.sort_by(|a, b| (a.root, &a.id).cmp(&(b.root, &b.id)));
        KbListing {
            learned_dir: self.learned_dir.to_string_lossy().into_owned(),
            entries,
        }
    }

    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<KbSearchRow>, AppError> {
        Ok(self
            .kb
            .search_hits(query, limit)?
            .into_iter()
            .map(|h| KbSearchRow {
                root: self.root_of(&h.id),
                id: h.id,
                summary: h.summary,
                score: h.score,
            })
            .collect())
    }

    pub fn entry(&self, id: &str) -> Result<Option<KbEntryText>, AppError> {
        let Some(entry) = self.kb.get_entry(id) else {
            return Ok(None);
        };
        let markdown = std::fs::read_to_string(&entry.path).map_err(|e| AppError::Io {
            path: entry.path.clone(),
            kind: e.kind(),
        })?;
        Ok(Some(KbEntryText {
            id: entry.frontmatter.id,
            root: self.root_of(id),
            path: entry.path.to_string_lossy().into_owned(),
            markdown,
        }))
    }
}

fn truncate(text: &str, width: usize) -> String {
    let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.chars().count() <= width {
        return one_line;
    }
    let cut: String = one_line.chars().take(width.saturating_sub(3)).collect();
    format!("{}...", cut.trim_end())
}

fn type_label(t: EntryType) -> String {
    serde_json::to_value(t)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn json_line(value: &impl Serialize, out: &mut impl Write) -> Result<(), AppError> {
    let text =
        serde_json::to_string(value).map_err(|e| AppError::InvalidArgument(e.to_string()))?;
    let _ = writeln!(out, "{text}");
    Ok(())
}

pub fn render_listing(listing: &KbListing, out: &mut impl Write) {
    if listing.entries.is_empty() {
        let _ = writeln!(out, "no entries (learned kb: {})", listing.learned_dir);
        return;
    }
    let rows: Vec<Vec<String>> = listing
        .entries
        .iter()
        .map(|e| {
            vec![
                e.id.clone(),
                type_label(e.entry_type),
                e.root.label().to_owned(),
                e.status.clone(),
                e.last_verified.clone(),
                truncate(&e.summary, SUMMARY_WIDTH),
            ]
        })
        .collect();
    write_table(
        out,
        &["id", "type", "root", "status", "last_verified", "summary"],
        &rows,
    );
    if !listing
        .entries
        .iter()
        .any(|e| e.root == KbRootKind::Learned)
    {
        let _ = writeln!(
            out,
            "no learned entries yet (learned kb: {})",
            listing.learned_dir
        );
    }
}

pub fn render_hits(hits: &[KbSearchRow], out: &mut impl Write) {
    if hits.is_empty() {
        let _ = writeln!(out, "no hits");
        return;
    }
    let rows: Vec<Vec<String>> = hits
        .iter()
        .map(|h| {
            vec![
                format!("{:.3}", h.score),
                h.id.clone(),
                h.root.label().to_owned(),
                truncate(&h.summary, SUMMARY_WIDTH),
            ]
        })
        .collect();
    write_table(out, &["score", "id", "root", "summary"], &rows);
}

fn list(view: &KbView, args: &KbListArgs, out: &mut impl Write) -> Result<(), AppError> {
    let listing = view.listing();
    if args.json {
        json_line(&listing, out)
    } else {
        render_listing(&listing, out);
        Ok(())
    }
}

fn search(view: &KbView, args: &KbSearchArgs, out: &mut impl Write) -> Result<(), AppError> {
    let hits = view.search(&args.query, args.limit)?;
    if args.json {
        json_line(&hits, out)
    } else {
        render_hits(&hits, out);
        Ok(())
    }
}

pub fn run(command: &KbCommand, db: &Path, out: &mut impl Write) -> Result<(), AppError> {
    let workdir = &command.target().workdir;
    if let KbCommand::Path(_) = command {
        let _ = writeln!(out, "{}", learned_dir_for(workdir, db)?.display());
        return Ok(());
    }
    let view = KbView::open(workdir, db)?;
    for note in &view.notes {
        eprintln!("kb: {note}");
    }
    match command {
        KbCommand::List(a) => list(&view, a, out),
        KbCommand::Search(a) => search(&view, a, out),
        KbCommand::Show(a) => {
            let Some(entry) = view.entry(&a.id)? else {
                return Err(AppError::InvalidArgument(format!(
                    "unknown kb entry '{}'",
                    a.id
                )));
            };
            let _ = writeln!(out, "path: {}", entry.path);
            let _ = writeln!(out, "root: {}", entry.root.label());
            let _ = writeln!(out);
            let _ = write!(out, "{}", entry.markdown);
            Ok(())
        }
        KbCommand::Path(_) => Ok(()),
    }
}
