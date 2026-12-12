#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use aos_core::{Budget, Complexity, NodeId, Risk, Scope};
use aos_kb::{Entry, EntryType, Frontmatter, KbHit, KbProposal};

use super::*;

struct WordCounter {
    calls: AtomicUsize,
    fail: bool,
}

impl WordCounter {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            fail: false,
        })
    }
}

impl TokenCounter for WordCounter {
    fn count<'a>(&'a self, _model: &'a str, text: &'a str) -> BoxFuture<'a, Result<u64>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let fail = self.fail;
        Box::pin(async move {
            if fail {
                return Err(Error::Count("rate limited".into()));
            }
            Ok(text.split_whitespace().count() as u64)
        })
    }
}

#[derive(Default)]
struct FakeKb {
    entries: BTreeMap<String, Entry>,
    hits: Vec<String>,
}

impl FakeKb {
    fn with(mut self, id: &str, summary: &str, body: &str) -> Self {
        self.entries.insert(
            id.to_owned(),
            Entry {
                frontmatter: Frontmatter {
                    id: id.to_owned(),
                    entry_type: EntryType::Pattern,
                    title: id.to_owned(),
                    summary: summary.to_owned(),
                    tags: vec![],
                    related: vec![],
                    sources: vec![],
                    status: "active".into(),
                    confidence: "verified".into(),
                    last_verified: "2026-12-13".into(),
                    decision: None,
                },
                body: body.to_owned(),
                path: PathBuf::from(format!("patterns/{id}.md")),
            },
        );
        self
    }

    fn hits(mut self, ids: &[&str]) -> Self {
        self.hits = ids.iter().map(|s| (*s).to_owned()).collect();
        self
    }
}

impl KnowledgeBase for FakeKb {
    fn search<'a>(
        &'a self,
        _query: &'a str,
        limit: usize,
    ) -> BoxFuture<'a, aos_kb::Result<Vec<KbHit>>> {
        let hits = self
            .hits
            .iter()
            .take(limit)
            .map(|id| KbHit {
                id: id.clone(),
                summary: String::new(),
                score: 1.0,
            })
            .collect();
        Box::pin(async move { Ok(hits) })
    }

    fn get<'a>(&'a self, id: &'a str) -> BoxFuture<'a, aos_kb::Result<Option<Entry>>> {
        let e = self.entries.get(id).cloned();
        Box::pin(async move { Ok(e) })
    }

    fn list(&self) -> BoxFuture<'_, aos_kb::Result<Vec<Frontmatter>>> {
        Box::pin(async move { Ok(vec![]) })
    }

    fn propose(&self, _proposal: KbProposal) -> BoxFuture<'_, aos_kb::Result<String>> {
        Box::pin(async move { Ok(String::new()) })
    }

    fn commit<'a>(&'a self, _proposal_id: &'a str) -> BoxFuture<'a, aos_kb::Result<()>> {
        Box::pin(async move { Ok(()) })
    }
}

fn node(goal: &str, read: &[&str], kb_refs: &[&str]) -> TaskNode {
    TaskNode {
        id: NodeId::new("n1").unwrap(),
        title: "fix the parser".into(),
        kind: "bugfix".into(),
        goal: goal.into(),
        acceptance: vec!["tests pass".into()],
        scope: Scope {
            read: read.iter().map(|s| (*s).to_owned()).collect(),
            write: vec![],
        },
        deps: vec![],
        complexity: Complexity::new(2).unwrap(),
        risk: Risk::Low,
        verify: vec!["true".into()],
        kb_refs: kb_refs.iter().map(|s| (*s).to_owned()).collect(),
        budget: Budget::default(),
    }
}

fn query<'a>(node: &'a TaskNode, dir: &'a Path) -> ContextQuery<'a> {
    ContextQuery {
        node,
        request_text: "fix it",
        workdir: dir,
        model: "claude-haiku-5-5",
    }
}

fn sources(pack: &ContextPack) -> Vec<&str> {
    pack.items.iter().map(|i| i.source.as_str()).collect()
}

fn workdir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("src/b.rs"), "fn b() {}\n").unwrap();
    std::fs::write(dir.path().join("src/a.rs"), "fn a() {}\nfn a2() {}\n").unwrap();
    dir
}

#[tokio::test]
async fn order_is_stable_kb_then_sorted_files() {
    let dir = workdir();
    let kb = FakeKb::default()
        .with("ref-one", "first", "body one")
        .with("hit-two", "second", "body two")
        .hits(&["hit-two"]);
    let asm = PackAssembler::new(Arc::new(kb), WordCounter::new());
    let n = node("fix parse", &["src/b.rs", "src/a.rs"], &["ref-one"]);
    let first = asm.build(query(&n, dir.path()), 10_000).await.unwrap();
    assert_eq!(
        sources(&first),
        ["kb:ref-one", "kb:hit-two", "src/a.rs", "src/b.rs"]
    );
    assert_eq!(first.items[2].text, "1\tfn a() {}\n2\tfn a2() {}");
    assert_eq!(first.items[0].text, "first\n\nbody one");
    let second = asm.build(query(&n, dir.path()), 10_000).await.unwrap();
    assert_eq!(first, second);
    let rendered = first.render();
    assert!(rendered.starts_with(CONTEXT_HEADER), "{rendered}");
    assert!(rendered.find("=== kb:ref-one").unwrap() < rendered.find("=== src/a.rs").unwrap());
}

#[tokio::test]
async fn budget_is_never_exceeded() {
    let dir = workdir();
    let big: String = (1..=120)
        .map(|i| {
            if i == 60 {
                "let parse_header = 1;\n".to_owned()
            } else {
                format!("let filler_{i} = {i};\n")
            }
        })
        .collect();
    std::fs::write(dir.path().join("src/big.rs"), big).unwrap();
    let kb = FakeKb::default()
        .with(
            "ref-one",
            "first entry summary",
            "a body of several words here",
        )
        .with("hit-two", "second", "body two")
        .hits(&["hit-two"]);
    let asm = PackAssembler::new(Arc::new(kb), WordCounter::new());
    let n = node(
        "change parse_header",
        &["src/a.rs", "src/big.rs", "src/b.rs"],
        &["ref-one"],
    );
    for budget in 0..700 {
        let pack = asm.build(query(&n, dir.path()), budget).await.unwrap();
        assert!(pack.tokens <= budget, "budget {budget}: {}", pack.tokens);
        assert_eq!(
            pack.tokens,
            pack.items.iter().map(|i| i.tokens).sum::<u64>()
        );
        for item in &pack.items {
            assert_eq!(
                item.tokens,
                render_item(&item.source, &item.text)
                    .split_whitespace()
                    .count() as u64
            );
        }
    }
}

#[tokio::test]
async fn oversized_file_falls_back_to_slices_around_goal_identifiers() {
    let dir = tempfile::tempdir().unwrap();
    let big: String = (1..=200)
        .map(|i| match i {
            100 => "fn parse_header(input: &str) {}\n".to_owned(),
            _ => format!("let filler_{i} = {i};\n"),
        })
        .collect();
    std::fs::write(dir.path().join("big.rs"), big).unwrap();
    let asm = PackAssembler::new(Arc::new(FakeKb::default()), WordCounter::new());
    let n = node("make parse_header accept empty input", &["big.rs"], &[]);
    let pack = asm.build(query(&n, dir.path()), 250).await.unwrap();
    assert_eq!(sources(&pack), ["big.rs:80-120"]);
    let text = &pack.items[0].text;
    assert!(text.starts_with("80\tlet filler_80"), "{text}");
    assert!(text.contains("100\tfn parse_header"), "{text}");
    assert!(text.ends_with("120\tlet filler_120 = 120;"), "{text}");
    assert!(pack.tokens <= 250);
}

#[test]
fn overlapping_windows_merge() {
    let lines: Vec<String> = (1..=100).map(|i| format!("line {i}")).collect();
    let mut lines: Vec<&str> = lines.iter().map(String::as_str).collect();
    lines[29] = "call target_fn";
    lines[49] = "call target_fn";
    lines[94] = "call target_fn";
    let idents: BTreeSet<String> = ["target_fn".to_owned()].into();
    assert_eq!(slices(&lines, &idents), [(10, 70), (75, 100)]);
}

#[tokio::test]
async fn escaping_paths_are_rejected() {
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("secret.txt"), "secret words").unwrap();
    let dir = workdir();
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        outside.path().join("secret.txt"),
        dir.path().join("link.txt"),
    )
    .unwrap();
    let abs = outside.path().join("secret.txt");
    let abs = abs.to_string_lossy().into_owned();
    let asm = PackAssembler::new(Arc::new(FakeKb::default()), WordCounter::new());
    let n = node(
        "g",
        &[
            "../secret.txt",
            &abs,
            "link.txt",
            "src/../src/a.rs",
            "src",
            "src/a.rs",
        ],
        &[],
    );
    let pack = asm.build(query(&n, dir.path()), 10_000).await.unwrap();
    assert_eq!(sources(&pack), ["src/a.rs"]);
}

#[tokio::test]
async fn kb_refs_come_before_search_hits_without_duplicates() {
    let dir = tempfile::tempdir().unwrap();
    let kb = FakeKb::default()
        .with("b", "bee", "b body")
        .with("c", "cee", "c body")
        .with("d", "dee", "d body")
        .with("e", "eee", "e body")
        .with("f", "eff", "f body")
        .hits(&["c", "b", "d", "e", "f"]);
    let asm = PackAssembler::new(Arc::new(kb), WordCounter::new());
    let n = node("g", &[], &["b", "b", "missing"]);
    let pack = asm.build(query(&n, dir.path()), 10_000).await.unwrap();
    assert_eq!(sources(&pack), ["kb:b", "kb:c", "kb:d", "kb:e"]);
}

#[tokio::test]
async fn counter_error_is_an_error() {
    let dir = workdir();
    let counter = Arc::new(WordCounter {
        calls: AtomicUsize::new(0),
        fail: true,
    });
    let asm = PackAssembler::new(Arc::new(FakeKb::default()), counter);
    let n = node("g", &["src/a.rs"], &[]);
    let err = asm.build(query(&n, dir.path()), 10_000).await.unwrap_err();
    assert!(matches!(err, Error::Count(_)), "{err}");
}

#[tokio::test]
async fn count_cache_hit_avoids_recount() {
    let dir = workdir();
    let counter = WordCounter::new();
    let asm = PackAssembler::new(Arc::new(FakeKb::default()), counter.clone());
    let n = node("g", &["src/a.rs", "src/b.rs"], &[]);
    asm.build(query(&n, dir.path()), 10_000).await.unwrap();
    assert_eq!(counter.calls.load(Ordering::SeqCst), 2);
    asm.build(query(&n, dir.path()), 10_000).await.unwrap();
    assert_eq!(counter.calls.load(Ordering::SeqCst), 2);
    let mut other = query(&n, dir.path());
    other.model = "claude-opus-5-5";
    asm.build(other, 10_000).await.unwrap();
    assert_eq!(counter.calls.load(Ordering::SeqCst), 4);
}

#[test]
fn identifiers_follow_the_pattern() {
    let ids = identifiers("fix parse_header in 9abcd x_1 abc Foo_Bar!");
    assert_eq!(
        ids.into_iter().collect::<Vec<_>>(),
        ["Foo_Bar", "abcd", "parse_header"]
    );
}
