#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};

use aos_cli::args::{Cli, Command};
use aos_cli::kbview;
use aos_kb::{DirKb, KbProposal, KbRoot, KnowledgeBase};
use clap::Parser;
use serde_json::Value;

fn markdown(id: &str, summary: &str) -> String {
    format!(
        "---\nid: {id}\ntype: pattern\ntitle: {id}\nsummary: {summary}\ntags: [x, y]\nrelated: []\nsources: [src/lib.rs]\nstatus: active\nconfidence: verified\nlast_verified: 2026-12-13@abc1234\n---\n# {id}\n\nBody of {id} about giraffes.\n"
    )
}

struct Fixture {
    _work: tempfile::TempDir,
    _state: tempfile::TempDir,
    work: PathBuf,
    db: PathBuf,
}

fn fixture() -> Fixture {
    let work = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let w = work.path().canonicalize().unwrap();
    std::fs::create_dir_all(w.join("kb")).unwrap();
    std::fs::write(
        w.join("kb/zeta-repo.md"),
        markdown("zeta-repo", "a repository fact"),
    )
    .unwrap();
    std::fs::write(
        w.join("kb/alpha-repo.md"),
        markdown(
            "alpha-repo",
            "a very long repository summary that keeps going and going well past the eighty character terminal width",
        ),
    )
    .unwrap();
    let db = state.path().join("events.db");
    Fixture {
        work: w,
        db,
        _work: work,
        _state: state,
    }
}

async fn learn(f: &Fixture, id: &str, summary: &str) {
    let dir = kbview::learned_dir_for(&f.work, &f.db).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    let kb = DirKb::open(vec![KbRoot {
        path: dir,
        writable: true,
    }])
    .unwrap();
    let pid = kb
        .propose(KbProposal {
            path: format!("gotchas/{id}.md"),
            markdown: markdown(id, summary),
        })
        .await
        .unwrap();
    kb.commit(&pid).await.unwrap();
}

fn run(f: &Fixture, args: &[&str]) -> Result<String, aos_cli::app::AppError> {
    let mut argv = vec!["aos", "kb"];
    argv.extend_from_slice(args);
    let work = f.work.to_str().unwrap();
    let db = f.db.to_str().unwrap();
    argv.extend(["--workdir", work, "--db", db]);
    let Command::Kb(k) = Cli::try_parse_from(argv).unwrap().command else {
        panic!("expected kb");
    };
    let mut out = Vec::new();
    kbview::run(&k.command, &f.db, &mut out)?;
    Ok(String::from_utf8(out).unwrap())
}

fn lines(text: &str) -> Vec<&str> {
    text.lines().collect()
}

#[tokio::test]
async fn list_prints_repo_then_learned_sorted_by_id() {
    let f = fixture();
    learn(&f, "learned-one", "a learned fact").await;
    let text = run(&f, &["list"]).unwrap();
    let rows = lines(&text);
    assert!(rows[0].starts_with("id"));
    for h in ["type", "root", "status", "last_verified", "summary"] {
        assert!(rows[0].contains(h), "{}", rows[0]);
    }
    assert!(rows[1].starts_with("alpha-repo"), "{text}");
    assert!(rows[1].contains("pattern") && rows[1].contains("repo"));
    assert!(rows[1].contains("2026-12-13@abc1234"));
    assert!(rows[1].ends_with("..."), "{}", rows[1]);
    assert!(rows[2].starts_with("zeta-repo"));
    assert!(rows[3].starts_with("learned-one") && rows[3].contains("learned"));
    assert_eq!(rows.len(), 4);
}

#[tokio::test]
async fn list_json_carries_root_and_learned_dir() {
    let f = fixture();
    learn(&f, "learned-one", "a learned fact").await;
    let text = run(&f, &["list", "--json"]).unwrap();
    let v: Value = serde_json::from_str(text.trim()).unwrap();
    let dir = kbview::learned_dir_for(&f.work, &f.db).unwrap();
    assert_eq!(v["learned_dir"], dir.to_str().unwrap());
    let ids: Vec<(&str, &str)> = v["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["id"].as_str().unwrap(), e["root"].as_str().unwrap()))
        .collect();
    assert_eq!(
        ids,
        [
            ("alpha-repo", "repo"),
            ("zeta-repo", "repo"),
            ("learned-one", "learned")
        ]
    );
    assert_eq!(v["entries"][0]["type"], "pattern");
    assert_eq!(v["entries"][0]["tags"], serde_json::json!(["x", "y"]));
}

#[test]
fn empty_learned_kb_says_so_and_creates_nothing() {
    let f = fixture();
    let text = run(&f, &["list"]).unwrap();
    assert!(text.contains("no learned entries yet"), "{text}");
    assert!(text.contains("alpha-repo"));
    assert!(!Path::new(&kbview::learned_dir_for(&f.work, &f.db).unwrap()).exists());

    let bare = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let g = Fixture {
        work: bare.path().canonicalize().unwrap(),
        db: state.path().join("events.db"),
        _work: bare,
        _state: state,
    };
    let text = run(&g, &["list"]).unwrap();
    assert!(text.starts_with("no entries"), "{text}");
    let text = run(&g, &["list", "--json"]).unwrap();
    let v: Value = serde_json::from_str(text.trim()).unwrap();
    assert_eq!(v["entries"], serde_json::json!([]));
}

#[tokio::test]
async fn search_ranks_hits_with_their_root() {
    let f = fixture();
    learn(&f, "learned-one", "about okapis").await;
    let text = run(&f, &["search", "okapis"]).unwrap();
    let rows = lines(&text);
    assert!(rows[0].contains("score") && rows[0].contains("id"));
    assert!(rows[1].contains("learned-one") && rows[1].contains("learned"));
    let text = run(&f, &["search", "giraffes", "--limit", "2", "--json"]).unwrap();
    let v: Value = serde_json::from_str(text.trim()).unwrap();
    assert_eq!(v.as_array().unwrap().len(), 2);
    assert!(v[0]["score"].as_f64().unwrap() > 0.0);
    assert!(v[0]["root"].is_string() && v[0]["summary"].is_string());
    let text = run(&f, &["search", "nonexistentterm"]).unwrap();
    assert_eq!(text.trim(), "no hits");
}

#[tokio::test]
async fn show_prints_path_and_full_markdown_and_refuses_unknown_ids() {
    let f = fixture();
    learn(&f, "learned-one", "a learned fact").await;
    let text = run(&f, &["show", "learned-one"]).unwrap();
    let dir = kbview::learned_dir_for(&f.work, &f.db).unwrap();
    let file = dir.join("gotchas/learned-one.md");
    assert!(
        text.starts_with(&format!("path: {}\nroot: learned\n\n", file.display())),
        "{text}"
    );
    assert!(text.ends_with(&markdown("learned-one", "a learned fact")));
    let text = run(&f, &["show", "zeta-repo"]).unwrap();
    assert!(text.contains("root: repo") && text.contains("kb/zeta-repo.md"));
    let err = run(&f, &["show", "ghost"]).unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert!(err.to_string().contains("ghost"));
}

#[test]
fn path_prints_the_learned_dir_without_creating_it() {
    let f = fixture();
    let text = run(&f, &["path"]).unwrap();
    let dir = kbview::learned_dir_for(&f.work, &f.db).unwrap();
    assert_eq!(text.trim(), dir.to_str().unwrap());
    assert!(dir.starts_with(f.db.parent().unwrap().join("kb")));
    assert!(!dir.exists());
}

#[test]
fn a_db_inside_the_workdir_is_refused() {
    let mut f = fixture();
    f.db = f.work.join("events.db");
    assert_eq!(run(&f, &["list"]).unwrap_err().exit_code(), 2);
}
