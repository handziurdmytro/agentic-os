#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::Arc;

use aos_sandbox::SandboxId;
use aos_tools::fs::{EditFile, ReadFile, WriteFile};
use aos_tools::schema::check_strict_schema;
use aos_tools::{ReadTracker, Risk, Tool, ToolContext, ToolOutput, WriteTargets};
use serde_json::{Value, json};

struct Env {
    _dir: tempfile::TempDir,
    root: PathBuf,
    ctx: ToolContext,
    read: ReadFile,
    write: WriteFile,
    edit: EditFile,
}

fn env() -> Env {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let t = Arc::new(ReadTracker::new());
    Env {
        ctx: ToolContext {
            sandbox: SandboxId("s".into()),
            root: root.clone(),
            caps: None,
        },
        root,
        read: ReadFile::new(t.clone()),
        write: WriteFile::new(t.clone()),
        edit: EditFile::new(t),
        _dir: dir,
    }
}

async fn run(t: &dyn Tool, e: &Env, v: Value) -> ToolOutput {
    t.execute(&e.ctx, v).await.unwrap()
}

#[tokio::test]
async fn read_numbers_lines_and_pages() {
    let e = env();
    let body: String = (1..=5).map(|i| format!("line{i}\n")).collect();
    std::fs::write(e.root.join("a.txt"), body).unwrap();
    let o = run(&e.read, &e, json!({"path":"a.txt","offset":2,"limit":2})).await;
    assert!(!o.is_error, "{}", o.content);
    assert_eq!(
        o.content,
        "     2\tline2\n     3\tline3\n[2 more lines; continue with offset 4]\n"
    );
    let o = run(&e.read, &e, json!({"path":"a.txt"})).await;
    assert!(o.content.starts_with("     1\tline1\n"));
    assert!(!o.content.contains("more lines"));
    std::fs::write(e.root.join("long.txt"), "x".repeat(3000)).unwrap();
    let o = run(&e.read, &e, json!({"path":"long.txt"})).await;
    assert!(o.content.contains("[line truncated]"));
    std::fs::write(e.root.join("bin"), [1u8, 0, 2]).unwrap();
    assert!(run(&e.read, &e, json!({"path":"bin"})).await.is_error);
    assert!(run(&e.read, &e, json!({"nope":1})).await.is_error);
    assert!(run(&e.read, &e, json!({"path":"."})).await.is_error);
}

#[tokio::test]
async fn read_then_edit_succeeds() {
    let e = env();
    let p = e.root.join("a.txt");
    std::fs::write(&p, "hello world\n").unwrap();
    run(&e.read, &e, json!({"path":"a.txt"})).await;
    let o = run(
        &e.edit,
        &e,
        json!({"path":"a.txt","old_string":"world","new_string":"rust"}),
    )
    .await;
    assert!(!o.is_error, "{}", o.content);
    assert_eq!(o.content, "edited a.txt: 1 replacement(s)");
    assert_eq!(std::fs::read_to_string(&p).unwrap(), "hello rust\n");
    let o = run(
        &e.edit,
        &e,
        json!({"path":"a.txt","old_string":"rust","new_string":"Rust"}),
    )
    .await;
    assert!(!o.is_error, "{}", o.content);
}

#[tokio::test]
async fn edit_without_read_is_error() {
    let e = env();
    std::fs::write(e.root.join("a.txt"), "x").unwrap();
    let o = run(
        &e.edit,
        &e,
        json!({"path":"a.txt","old_string":"x","new_string":"y"}),
    )
    .await;
    assert!(o.is_error);
    assert!(o.content.contains("read_file it first"));
}

#[tokio::test]
async fn edit_after_external_change_is_stale() {
    let e = env();
    let p = e.root.join("a.txt");
    std::fs::write(&p, "x").unwrap();
    run(&e.read, &e, json!({"path":"a.txt"})).await;
    std::fs::write(&p, "xx").unwrap();
    let o = run(
        &e.edit,
        &e,
        json!({"path":"a.txt","old_string":"x","new_string":"y"}),
    )
    .await;
    assert!(o.is_error);
    assert!(
        o.content
            .contains("file changed since it was read; read it again")
    );
    assert_eq!(std::fs::read_to_string(&p).unwrap(), "xx");
}

#[tokio::test]
async fn edit_requires_unique_match() {
    let e = env();
    std::fs::write(e.root.join("a.txt"), "ab ab").unwrap();
    run(&e.read, &e, json!({"path":"a.txt"})).await;
    let o = run(
        &e.edit,
        &e,
        json!({"path":"a.txt","old_string":"ab","new_string":"c"}),
    )
    .await;
    assert!(o.is_error);
    assert!(
        o.content
            .contains("found 2 matches; add context or set replace_all")
    );
    let o = run(
        &e.edit,
        &e,
        json!({"path":"a.txt","old_string":"zz","new_string":"c"}),
    )
    .await;
    assert!(o.is_error);
    assert!(o.content.contains("old_string not found"));
    for (old, new) in [("", "c"), ("ab", "ab")] {
        let o = run(
            &e.edit,
            &e,
            json!({"path":"a.txt","old_string":old,"new_string":new}),
        )
        .await;
        assert!(o.is_error);
    }
}

#[tokio::test]
async fn replace_all_replaces_every_match() {
    let e = env();
    let p = e.root.join("a.txt");
    std::fs::write(&p, "ab ab ab").unwrap();
    run(&e.read, &e, json!({"path":"a.txt"})).await;
    let o = run(
        &e.edit,
        &e,
        json!({"path":"a.txt","old_string":"ab","new_string":"c","replace_all":true}),
    )
    .await;
    assert!(!o.is_error, "{}", o.content);
    assert_eq!(o.content, "edited a.txt: 3 replacement(s)");
    assert_eq!(std::fs::read_to_string(&p).unwrap(), "c c c");
}

#[tokio::test]
async fn write_new_file_creates_parents() {
    let e = env();
    let o = run(&e.write, &e, json!({"path":"a/b/c.txt","content":"hi"})).await;
    assert!(!o.is_error, "{}", o.content);
    assert_eq!(
        std::fs::read_to_string(e.root.join("a/b/c.txt")).unwrap(),
        "hi"
    );
    let o = run(
        &e.edit,
        &e,
        json!({"path":"a/b/c.txt","old_string":"hi","new_string":"yo"}),
    )
    .await;
    assert!(!o.is_error, "{}", o.content);
    let names: Vec<_> = std::fs::read_dir(e.root.join("a/b")).unwrap().collect();
    assert_eq!(names.len(), 1);
}

#[tokio::test]
async fn write_existing_requires_fresh_read() {
    let e = env();
    let p = e.root.join("a.txt");
    std::fs::write(&p, "old").unwrap();
    let o = run(&e.write, &e, json!({"path":"a.txt","content":"new"})).await;
    assert!(o.is_error);
    assert!(o.content.contains("read_file it first"));
    run(&e.read, &e, json!({"path":"a.txt"})).await;
    std::fs::write(&p, "other").unwrap();
    let o = run(&e.write, &e, json!({"path":"a.txt","content":"new"})).await;
    assert!(o.is_error);
    assert!(
        o.content
            .contains("file changed since it was read; read it again")
    );
    run(&e.read, &e, json!({"path":"a.txt"})).await;
    let o = run(&e.write, &e, json!({"path":"a.txt","content":"new"})).await;
    assert!(!o.is_error, "{}", o.content);
    assert_eq!(std::fs::read_to_string(&p).unwrap(), "new");
}

#[tokio::test]
async fn write_refuses_symlink_final_component() {
    let e = env();
    std::fs::write(e.root.join("real.txt"), "r").unwrap();
    std::os::unix::fs::symlink(e.root.join("real.txt"), e.root.join("link.txt")).unwrap();
    run(&e.read, &e, json!({"path":"link.txt"})).await;
    let o = run(&e.write, &e, json!({"path":"link.txt","content":"x"})).await;
    assert!(o.is_error);
    assert!(o.content.contains("symlink"));
    let o = run(
        &e.edit,
        &e,
        json!({"path":"link.txt","old_string":"r","new_string":"x"}),
    )
    .await;
    assert!(o.is_error);
    assert_eq!(
        std::fs::read_to_string(e.root.join("real.txt")).unwrap(),
        "r"
    );
}

#[tokio::test]
async fn paths_outside_root_are_errors() {
    let e = env();
    let outside = tempfile::tempdir().unwrap();
    let out_file = outside.path().join("secret.txt");
    std::fs::write(&out_file, "s").unwrap();
    std::os::unix::fs::symlink(outside.path(), e.root.join("link")).unwrap();
    let abs = out_file.to_str().unwrap();
    for p in ["../x", abs, "link/secret.txt", "link"] {
        let o = run(&e.read, &e, json!({"path":p})).await;
        assert!(o.is_error, "read {p}");
        let o = run(&e.write, &e, json!({"path":p,"content":"x"})).await;
        assert!(o.is_error, "write {p}");
        let o = run(
            &e.edit,
            &e,
            json!({"path":p,"old_string":"s","new_string":"t"}),
        )
        .await;
        assert!(o.is_error, "edit {p}");
    }
    assert_eq!(std::fs::read_to_string(&out_file).unwrap(), "s");
}

#[tokio::test]
async fn schemas_are_strict() {
    let e = env();
    let tools: [(&dyn Tool, &str, Risk); 3] = [
        (&e.read, "read_file", Risk::ReadOnly),
        (&e.write, "write_file", Risk::Reversible),
        (&e.edit, "edit_file", Risk::Reversible),
    ];
    for (t, name, risk) in tools {
        let s = t.spec();
        assert_eq!(s.name, name);
        assert_eq!(s.risk, risk);
        check_strict_schema(&s.input_schema).unwrap();
    }
}

#[test]
fn write_targets_are_the_resolved_root_relative_path() {
    let e = env();
    assert_eq!(
        e.write.write_targets(
            &json!({"path": "./src/../src/b.rs", "content": "x"}),
            &e.ctx
        ),
        WriteTargets::Exact(vec!["src/b.rs".into()])
    );
    let abs = e.root.join("docs/a.md").to_string_lossy().into_owned();
    assert_eq!(
        e.edit.write_targets(
            &json!({"path": abs, "old_string": "a", "new_string": "b"}),
            &e.ctx
        ),
        WriteTargets::Exact(vec!["docs/a.md".into()])
    );
    assert_eq!(
        e.write
            .write_targets(&json!({"path": "../x", "content": "x"}), &e.ctx),
        WriteTargets::Exact(vec![])
    );
    assert_eq!(
        e.write.write_targets(&json!({"content": "x"}), &e.ctx),
        WriteTargets::Exact(vec![])
    );
    assert_eq!(
        e.read.write_targets(&json!({"path": "a.txt"}), &e.ctx),
        WriteTargets::Exact(vec![])
    );
}
