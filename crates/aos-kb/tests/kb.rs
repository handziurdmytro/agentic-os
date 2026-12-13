#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::path::{Path, PathBuf};

use aos_kb::{DirKb, Error, KbProposal, KbRoot, KnowledgeBase, parse_entry};

fn repo_kb() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../kb")
}

fn md(id: &str, title: &str, body: &str) -> String {
    format!(
        "---\nid: {id}\ntype: pattern\ntitle: {title}\nsummary: A short summary for {id}\ntags: [alpha, beta]\nrelated: []\nsources: [crates/aos-kb/src/lib.rs]\nstatus: active\nconfidence: verified\nlast_verified: 2026-12-13@abcdef0\n---\n{body}\n"
    )
}

fn problems(path: &str, text: &str) -> Vec<String> {
    match parse_entry(Path::new(path), text) {
        Err(Error::Invalid { problems, .. }) => problems,
        other => panic!("expected Invalid, got {other:?}"),
    }
}

fn tmp_kb() -> (tempfile::TempDir, DirKb) {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("kb")).unwrap();
    fs::write(
        dir.path().join("kb/one.md"),
        md("one", "Retry budget", "Backoff with jitter."),
    )
    .unwrap();
    fs::write(
        dir.path().join("kb/two.md"),
        md("two", "Tokio runtime", "Spawn blocking work on a pool."),
    )
    .unwrap();
    let kb = DirKb::open(vec![KbRoot {
        path: dir.path().join("kb"),
        writable: true,
    }])
    .unwrap();
    (dir, kb)
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    for item in fs::read_dir(dir).unwrap() {
        let p = item.unwrap().path();
        if p.is_dir() {
            walk(&p, out);
        } else if p.extension().is_some_and(|e| e == "md") {
            out.push(p);
        }
    }
}

#[test]
fn parses_every_real_kb_entry() {
    let kb = DirKb::open(vec![KbRoot {
        path: repo_kb(),
        writable: false,
    }])
    .unwrap();
    let mut files = Vec::new();
    walk(&repo_kb(), &mut files);
    let skipped = ["INDEX.md", "README.md"];
    let expected = files
        .iter()
        .filter(|p| {
            let rel = p.strip_prefix(repo_kb()).unwrap();
            let s = rel.to_string_lossy();
            !skipped.contains(&s.as_ref())
                && !s.starts_with("_templates")
                && !s.starts_with("journal")
        })
        .count();
    assert!(expected > 50);
    assert_eq!(kb.list_entries().len(), expected);
}

#[test]
fn accepts_a_valid_entry() {
    let e = parse_entry(Path::new("kb/one.md"), &md("one", "T", "body")).unwrap();
    assert_eq!(e.frontmatter.tags, ["alpha", "beta"]);
    assert_eq!(e.body, "body\n");
}

#[test]
fn rejects_missing_field() {
    let text = md("one", "T", "b").replace("summary: A short summary for one\n", "");
    assert!(
        problems("one.md", &text)
            .iter()
            .any(|p| p.contains("'summary'"))
    );
}

#[test]
fn rejects_bad_enums() {
    let text = md("one", "T", "b")
        .replace("type: pattern", "type: essay")
        .replace("status: active", "status: wip")
        .replace("confidence: verified", "confidence: sure");
    let p = problems("one.md", &text);
    assert!(p.iter().any(|p| p.contains("bad type")));
    assert!(p.iter().any(|p| p.contains("bad status")));
    assert!(p.iter().any(|p| p.contains("bad confidence")));
}

#[test]
fn rejects_long_summary() {
    let text = md("one", "T", "b").replace("A short summary for one", &"x".repeat(201));
    assert!(
        problems("one.md", &text)
            .iter()
            .any(|p| p.contains("summary is 201"))
    );
}

#[test]
fn rejects_id_stem_mismatch_and_bad_date() {
    let text = md("one", "T", "b").replace("2026-12-13@abcdef0", "2026-12-13");
    let p = problems("other.md", &text);
    assert!(p.iter().any(|p| p.contains("lowercased file name")));
    assert!(p.iter().any(|p| p.contains("last_verified")));
}

#[test]
fn rejects_unclosed_frontmatter_and_malformed_line() {
    assert!(
        problems("one.md", "---\nid: one\n")
            .iter()
            .any(|p| p.contains("unclosed"))
    );
    let text = md("one", "T", "b").replace("title: T", "title T");
    assert!(
        problems("one.md", &text)
            .iter()
            .any(|p| p.contains("malformed"))
    );
}

#[test]
fn rejects_line_limit_and_adr_rules() {
    let long = md("one", "T", &"line\n".repeat(100));
    assert!(
        problems("one.md", &long)
            .iter()
            .any(|p| p.contains("max 80"))
    );
    let adr = md("adr-1", "T", "b").replace("type: pattern", "type: adr");
    let p = problems("adr-1.md", &adr);
    assert!(p.iter().any(|p| p.contains("decision")));
    assert!(p.iter().any(|p| p.contains("ADR-NNNN")));
}

#[test]
fn ignores_unknown_frontmatter_keys() {
    let text = md("one", "T", "b").replace("status: active", "status: active\nowner: me");
    assert!(parse_entry(Path::new("one.md"), &text).is_ok());
}

#[tokio::test]
async fn search_ranks_by_title_and_body() {
    let (_d, kb) = tmp_kb();
    let hits = kb.search("retry", 5).await.unwrap();
    assert_eq!(hits[0].id, "one");
    let hits = kb.search("blocking pool", 5).await.unwrap();
    assert_eq!(hits[0].id, "two");
    assert!(hits.windows(2).all(|w| w[0].score >= w[1].score));
    assert!(kb.search("retry", 0).await.unwrap().is_empty());
}

#[tokio::test]
async fn garbage_query_does_not_fail() {
    let (_d, kb) = tmp_kb();
    for q in [
        "\"unclosed",
        "((",
        "title:",
        "AND",
        "a:b:c",
        "",
        "[x TO",
        "***",
        "retry)",
    ] {
        assert!(kb.search(q, 5).await.is_ok(), "{q}");
    }
    assert_eq!(kb.search("retry)", 5).await.unwrap()[0].id, "one");
}

#[tokio::test]
async fn propose_commit_writes_lint_clean_file_and_is_searchable() {
    let (dir, kb) = tmp_kb();
    let markdown = md("three", "Quantum widgets", "Entangled widget handling.");
    let pid = kb
        .propose(KbProposal {
            path: "kb/sub/three.md".into(),
            markdown: markdown.clone(),
        })
        .await
        .unwrap();
    assert!(kb.search("quantum", 5).await.unwrap().is_empty());
    kb.commit(&pid).await.unwrap();
    let written = dir.path().join("kb/sub/three.md");
    assert_eq!(fs::read_to_string(&written).unwrap(), markdown);
    parse_entry(&written, &fs::read_to_string(&written).unwrap()).unwrap();
    assert_eq!(kb.search("quantum", 5).await.unwrap()[0].id, "three");
    assert_eq!(kb.get("three").await.unwrap().unwrap().path, written);
    assert_eq!(kb.list().await.unwrap().len(), 3);
    assert!(matches!(
        kb.commit(&pid).await,
        Err(Error::UnknownProposal(_))
    ));
    let reopened = DirKb::open(vec![KbRoot {
        path: dir.path().join("kb"),
        writable: false,
    }])
    .unwrap();
    assert_eq!(reopened.list_entries().len(), 3);
}

#[tokio::test]
async fn propose_can_update_same_path_but_not_steal_id() {
    let (_d, kb) = tmp_kb();
    let update = md("one", "Retry budget v2", "Rewritten.");
    let pid = kb
        .propose(KbProposal {
            path: "kb/one.md".into(),
            markdown: update,
        })
        .await
        .unwrap();
    kb.commit(&pid).await.unwrap();
    assert_eq!(
        kb.get("one").await.unwrap().unwrap().frontmatter.title,
        "Retry budget v2"
    );
    let clash = kb
        .propose(KbProposal {
            path: "kb/dup.md".into(),
            markdown: md("dup", "T", "b").replace("id: dup", "id: one"),
        })
        .await;
    assert!(matches!(clash, Err(Error::Invalid { .. })));
    let rewrite = kb
        .propose(KbProposal {
            path: "kb/two.md".into(),
            markdown: md("two", "T", "b"),
        })
        .await;
    assert!(rewrite.is_ok());
    let dup = kb
        .propose(KbProposal {
            path: "kb/elsewhere/one.md".into(),
            markdown: md("one", "T", "b"),
        })
        .await;
    assert!(matches!(dup, Err(Error::DuplicateId { .. })));
}

#[tokio::test]
async fn read_only_root_and_bad_paths_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("ro")).unwrap();
    fs::create_dir_all(dir.path().join("rw")).unwrap();
    let kb = DirKb::open(vec![
        KbRoot {
            path: dir.path().join("ro"),
            writable: false,
        },
        KbRoot {
            path: dir.path().join("rw"),
            writable: true,
        },
    ])
    .unwrap();
    let propose = |path: String| {
        kb.propose(KbProposal {
            path,
            markdown: md("x", "T", "b"),
        })
    };
    let ro = dir.path().join("ro/x.md").to_string_lossy().into_owned();
    assert!(matches!(propose(ro).await, Err(Error::ReadOnlyRoot(_))));
    let out = dir
        .path()
        .join("elsewhere/x.md")
        .to_string_lossy()
        .into_owned();
    assert!(matches!(propose(out).await, Err(Error::OutsideRoots(_))));
    assert!(matches!(
        propose("rw/../x.md".into()).await,
        Err(Error::NotAnEntryPath { .. })
    ));
    assert!(matches!(
        propose("rw/INDEX.md".into()).await,
        Err(Error::NotAnEntryPath { .. })
    ));
    assert!(matches!(
        propose("rw/x.txt".into()).await,
        Err(Error::NotAnEntryPath { .. })
    ));
}

#[tokio::test]
async fn invalid_markdown_is_refused_and_nothing_is_written() {
    let (dir, kb) = tmp_kb();
    let bad = md("bad", "T", "b").replace("type: pattern", "type: nope");
    let r = kb
        .propose(KbProposal {
            path: "kb/bad.md".into(),
            markdown: bad,
        })
        .await;
    assert!(matches!(r, Err(Error::Invalid { .. })));
    assert!(!dir.path().join("kb/bad.md").exists());
}

#[test]
fn root_of_names_the_root_an_entry_came_from() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    fs::write(first.path().join("one.md"), md("one", "One", "Body.")).unwrap();
    fs::write(second.path().join("two.md"), md("two", "Two", "Body.")).unwrap();
    let kb = DirKb::open(vec![
        KbRoot {
            path: first.path().to_path_buf(),
            writable: false,
        },
        KbRoot {
            path: second.path().to_path_buf(),
            writable: true,
        },
    ])
    .unwrap();
    assert_eq!(kb.root_of("one").unwrap().path, first.path());
    assert!(!kb.root_of("one").unwrap().writable);
    assert_eq!(kb.root_of("two").unwrap().path, second.path());
    assert!(kb.root_of("missing").is_none());
}
