#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use aos_sandbox::SandboxId;
use aos_tools::schema::check_strict_schema;
use aos_tools::search::{ListFiles, Search};
use aos_tools::{Risk, Tool, ToolContext, ToolOutput};
use serde_json::{Value, json};

struct Env {
    _dir: tempfile::TempDir,
    root: PathBuf,
    ctx: ToolContext,
}

fn env() -> Env {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    Env {
        ctx: ToolContext {
            sandbox: SandboxId("s".into()),
            root: root.clone(),
            caps: None,
        },
        root,
        _dir: dir,
    }
}

fn put(e: &Env, rel: &str, body: &str) {
    let p = e.root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, body).unwrap();
}

async fn run(t: &dyn Tool, e: &Env, v: Value) -> ToolOutput {
    t.execute(&e.ctx, v).await.unwrap()
}

#[tokio::test]
async fn search_finds_matches_sorted() {
    let e = env();
    put(&e, "b.txt", "x\nneedle two\n");
    put(&e, "a/z.txt", "needle one\nother\nneedle three\n");
    put(&e, "bin.dat", "needle\0binary");
    put(&e, ".hidden", "needle hidden\n");
    put(&e, ".git/config", "needle git\n");
    let o = run(&Search::new(), &e, json!({"pattern":"needle"})).await;
    assert!(!o.is_error, "{}", o.content);
    assert_eq!(
        o.content,
        ".hidden:1: needle hidden\na/z.txt:1: needle one\na/z.txt:3: needle three\nb.txt:2: needle two\n"
    );
    let none = run(&Search::new(), &e, json!({"pattern":"zzz"})).await;
    assert!(!none.is_error);
    assert_eq!(none.content, "no matches");
}

#[tokio::test]
async fn search_respects_gitignore() {
    let e = env();
    put(&e, ".gitignore", "target/\n");
    put(&e, "target/x.txt", "needle\n");
    put(&e, "src/y.txt", "needle\n");
    let o = run(&Search::new(), &e, json!({"pattern":"needle"})).await;
    assert_eq!(o.content, "src/y.txt:1: needle\n");
}

#[tokio::test]
async fn search_glob_filters() {
    let e = env();
    put(&e, "a.rs", "needle\n");
    put(&e, "sub/b.rs", "needle\n");
    put(&e, "c.txt", "needle\n");
    let o = run(
        &Search::new(),
        &e,
        json!({"pattern":"needle","glob":"**/*.rs"}),
    )
    .await;
    assert_eq!(o.content, "a.rs:1: needle\nsub/b.rs:1: needle\n");
    let o = run(
        &Search::new(),
        &e,
        json!({"pattern":"needle","path":"sub","glob":"**/*.rs"}),
    )
    .await;
    assert_eq!(o.content, "sub/b.rs:1: needle\n");
    let bad = run(&Search::new(), &e, json!({"pattern":"needle","glob":"[a"})).await;
    assert!(bad.is_error);
}

#[tokio::test]
async fn invalid_regex_is_error() {
    let e = env();
    let o = run(&Search::new(), &e, json!({"pattern":"("})).await;
    assert!(o.is_error);
    assert!(o.content.contains("invalid regex"), "{}", o.content);
}

#[tokio::test]
async fn results_are_capped() {
    let e = env();
    let body: String = (0..10).map(|i| format!("hit {i}\n")).collect();
    put(&e, "f.txt", &body);
    let o = run(&Search::new(), &e, json!({"pattern":"hit","max_results":3})).await;
    assert!(!o.is_error);
    assert_eq!(o.content.lines().count(), 4);
    assert!(
        o.content.ends_with("[truncated at 3 matches]\n"),
        "{}",
        o.content
    );
    let long = format!("hit {}\n", "x".repeat(900));
    put(&e, "g.txt", &long);
    let o = run(
        &Search::new(),
        &e,
        json!({"pattern":"hit x","path":"g.txt"}),
    )
    .await;
    assert_eq!(
        o.content.trim_end().chars().count(),
        "g.txt:1: ".len() + 500
    );
}

#[tokio::test]
async fn list_files_sorted_and_globbed() {
    let e = env();
    put(&e, "b.rs", "");
    put(&e, "a/c.rs", "");
    put(&e, "a/d.txt", "");
    put(&e, ".git/HEAD", "");
    let o = run(&ListFiles::new(), &e, json!({})).await;
    assert_eq!(o.content, "a/c.rs\na/d.txt\nb.rs\n");
    let o = run(&ListFiles::new(), &e, json!({"glob":"**/*.rs"})).await;
    assert_eq!(o.content, "a/c.rs\nb.rs\n");
    let o = run(&ListFiles::new(), &e, json!({"max_results":1})).await;
    assert_eq!(o.content, "a/c.rs\n[truncated at 1 matches]\n");
}

#[tokio::test]
async fn path_outside_root_is_error() {
    let e = env();
    let o = run(&Search::new(), &e, json!({"pattern":"x","path":"../"})).await;
    assert!(o.is_error);
    let o = run(&ListFiles::new(), &e, json!({"path":"/etc"})).await;
    assert!(o.is_error);
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("s.txt"), "needle\n").unwrap();
    std::os::unix::fs::symlink(outside.path(), e.root.join("link")).unwrap();
    let o = run(
        &Search::new(),
        &e,
        json!({"pattern":"needle","path":"link"}),
    )
    .await;
    assert!(o.is_error);
    let o = run(&Search::new(), &e, json!({"pattern":"needle"})).await;
    assert_eq!(o.content, "no matches");
}

#[tokio::test]
async fn schemas_are_strict() {
    for t in [&Search::new() as &dyn Tool, &ListFiles::new()] {
        let s = t.spec();
        assert_eq!(s.risk, Risk::ReadOnly);
        assert_eq!(check_strict_schema(&s.input_schema), Ok(()));
    }
    assert_eq!(Search::new().spec().name, "search");
    assert_eq!(ListFiles::new().spec().name, "list_files");
}
