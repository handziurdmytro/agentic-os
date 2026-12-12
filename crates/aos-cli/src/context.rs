use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use aos_context::{ContextAssembler, PackAssembler, TokenCounter};
use aos_core::{BoxFuture, ModelRef};
use aos_kb::{DirKb, KbRoot};
use aos_librarian::{Librarian, LlmLibrarian};
use aos_model::{ChatMessage, ChatRequest, Decider, ModelProvider, Part, Role};
use sha2::{Digest, Sha256};

pub const BASELINE_TEXT: &str = "-";

pub struct ProviderCounter {
    provider: Arc<dyn ModelProvider>,
    baselines: Mutex<HashMap<String, u64>>,
}

impl ProviderCounter {
    pub fn new(provider: Arc<dyn ModelProvider>) -> Self {
        Self {
            provider,
            baselines: Mutex::new(HashMap::new()),
        }
    }

    async fn raw(&self, model: &str, text: &str) -> aos_context::Result<u64> {
        let model_ref = ModelRef::new(self.provider.provider().clone(), model)
            .map_err(|e| aos_context::Error::Count(e.to_string()))?;
        let request = ChatRequest {
            model: model_ref,
            system: Vec::new(),
            messages: vec![ChatMessage {
                role: Role::User,
                parts: vec![Part::Text {
                    text: text.to_owned(),
                }],
            }],
            tools: Vec::new(),
            max_output_tokens: 1,
            effort: None,
            output_schema: None,
            cache: Vec::new(),
            advisor: None,
        };
        self.provider
            .count_tokens(request)
            .await
            .map_err(|e| aos_context::Error::Count(e.to_string()))
    }

    async fn baseline(&self, model: &str) -> aos_context::Result<u64> {
        let known = self
            .baselines
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(model)
            .copied();
        if let Some(n) = known {
            return Ok(n);
        }
        let n = self.raw(model, BASELINE_TEXT).await?;
        self.baselines
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(model.to_owned(), n);
        Ok(n)
    }
}

impl TokenCounter for ProviderCounter {
    fn count<'a>(
        &'a self,
        model: &'a str,
        text: &'a str,
    ) -> BoxFuture<'a, aos_context::Result<u64>> {
        Box::pin(async move {
            let base = self.baseline(model).await?;
            let full = self.raw(model, text).await?;
            Ok(full.saturating_sub(base))
        })
    }
}

pub fn project_key(canonical: &Path) -> String {
    let name: String = canonical
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let name = if name.is_empty() {
        "root".to_owned()
    } else {
        name
    };
    let digest = Sha256::digest(canonical.as_os_str().as_encoded_bytes());
    let hex: String = digest.iter().take(4).map(|b| format!("{b:02x}")).collect();
    format!("{name}-{hex}")
}

pub fn learned_kb_dir(state_dir: &Path, canonical_workdir: &Path) -> PathBuf {
    state_dir.join("kb").join(project_key(canonical_workdir))
}

pub struct OpenedKb {
    pub kb: Option<Arc<DirKb>>,
    pub notes: Vec<String>,
}

pub fn open_kb(canonical_workdir: &Path, state_dir: &Path) -> OpenedKb {
    let mut notes = Vec::new();
    let learned = learned_kb_dir(state_dir, canonical_workdir);
    if let Err(e) = std::fs::create_dir_all(&learned) {
        notes.push(format!(
            "context: cannot create {}: {e}; running without a knowledge base",
            learned.display()
        ));
        return OpenedKb { kb: None, notes };
    }
    let writable = KbRoot {
        path: learned.clone(),
        writable: true,
    };
    let project = canonical_workdir.join("kb");
    if project.is_dir() {
        let roots = vec![
            KbRoot {
                path: project.clone(),
                writable: false,
            },
            writable.clone(),
        ];
        match DirKb::open(roots) {
            Ok(kb) => {
                return OpenedKb {
                    kb: Some(Arc::new(kb)),
                    notes,
                };
            }
            Err(e) => notes.push(format!("context: ignoring {}: {e}", project.display())),
        }
    }
    match DirKb::open(vec![writable]) {
        Ok(kb) => OpenedKb {
            kb: Some(Arc::new(kb)),
            notes,
        },
        Err(e) => {
            notes.push(format!(
                "context: ignoring {}: {e}; running without a knowledge base",
                learned.display()
            ));
            OpenedKb { kb: None, notes }
        }
    }
}

pub struct Learning {
    pub context: Option<Arc<dyn ContextAssembler>>,
    pub librarian: Option<Arc<dyn Librarian>>,
    pub notes: Vec<String>,
}

pub fn learning(
    provider: Arc<dyn ModelProvider>,
    canonical_workdir: &Path,
    state_dir: &Path,
    librarian: bool,
    decider: Option<Arc<dyn Decider>>,
) -> Learning {
    let opened = open_kb(canonical_workdir, state_dir);
    let mut notes = opened.notes;
    let Some(kb) = opened.kb else {
        return Learning {
            context: None,
            librarian: None,
            notes,
        };
    };
    let counter = Arc::new(ProviderCounter::new(provider.clone()));
    let context: Arc<dyn ContextAssembler> = Arc::new(PackAssembler::new(kb.clone(), counter));
    let librarian = if librarian {
        match LlmLibrarian::new(provider, kb) {
            Ok(l) => Some(Arc::new(l.with_decider(decider)) as Arc<dyn Librarian>),
            Err(e) => {
                notes.push(format!("librarian: {e}; running without lessons"));
                None
            }
        }
    } else {
        None
    };
    Learning {
        context: Some(context),
        librarian,
        notes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aos_kb::{KbProposal, KnowledgeBase};

    #[test]
    fn project_key_is_sanitized_basename_and_path_hash() {
        let key = project_key(Path::new("/home/me/my repo.v2"));
        let (name, hex) = key.rsplit_once('-').unwrap();
        assert_eq!(name, "my-repo-v2");
        assert_eq!(hex.len(), 8);
        assert!(
            hex.chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        );
        assert_ne!(key, project_key(Path::new("/other/my repo.v2")));
        assert_eq!(key, project_key(Path::new("/home/me/my repo.v2")));
        assert!(project_key(Path::new("/")).starts_with("root-"));
    }

    fn entry(id: &str, summary: &str) -> String {
        format!(
            "---\nid: {id}\ntype: pattern\ntitle: {id}\nsummary: {summary}\ntags: [x]\nrelated: []\nsources: [src/lib.rs]\nstatus: active\nconfidence: verified\nlast_verified: 2026-12-13@abc1234\n---\n# {id}\n\nBody of {id}.\n"
        )
    }

    #[tokio::test]
    async fn workdir_kb_is_read_only_and_learned_kb_lives_in_the_state_dir() {
        let work = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let work_path = work.path().canonicalize().unwrap();
        std::fs::create_dir_all(work_path.join("kb/patterns")).unwrap();
        std::fs::write(
            work_path.join("kb/patterns/retry-once.md"),
            entry("retry-once", "retry a failed call once"),
        )
        .unwrap();
        let opened = open_kb(&work_path, state.path());
        assert!(opened.notes.is_empty(), "{:?}", opened.notes);
        let kb = opened.kb.unwrap();
        assert!(kb.get("retry-once").await.unwrap().is_some());
        let learned = learned_kb_dir(state.path(), &work_path);
        assert!(learned.is_dir());
        let id = kb
            .propose(KbProposal {
                path: "patterns/learned.md".into(),
                markdown: entry("learned", "a learned fact"),
            })
            .await
            .unwrap();
        kb.commit(&id).await.unwrap();
        assert!(learned.join("patterns/learned.md").is_file());
        assert!(!work_path.join("kb/patterns/learned.md").exists());
    }

    #[test]
    fn broken_workdir_kb_is_ignored_with_a_note() {
        let work = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let work_path = work.path().canonicalize().unwrap();
        std::fs::create_dir_all(work_path.join("kb")).unwrap();
        std::fs::write(work_path.join("kb/broken.md"), "no frontmatter").unwrap();
        let opened = open_kb(&work_path, state.path());
        assert!(opened.kb.is_some());
        assert_eq!(opened.notes.len(), 1, "{:?}", opened.notes);
        assert!(opened.notes[0].contains("ignoring"), "{:?}", opened.notes);
    }
}
