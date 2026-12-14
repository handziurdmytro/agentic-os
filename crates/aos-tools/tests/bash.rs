#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};

use aos_core::BoxFuture;
use aos_sandbox::{
    Confinement, Error, ExecOutput, ExecRequest, LocalSandbox, Sandbox, SandboxId, SandboxSpec,
};
use aos_tools::bash::Bash;
use aos_tools::schema::check_strict_schema;
use aos_tools::{Risk, Tool, ToolContext, WriteTargets};
use serde_json::json;

struct Fake {
    seen: Mutex<Vec<ExecRequest>>,
    result: Mutex<Option<aos_sandbox::Result<ExecOutput>>>,
}

impl Fake {
    fn new(result: aos_sandbox::Result<ExecOutput>) -> Arc<Self> {
        Arc::new(Self {
            seen: Mutex::new(Vec::new()),
            result: Mutex::new(Some(result)),
        })
    }
}

impl Sandbox for Fake {
    fn create(&self, _spec: SandboxSpec) -> BoxFuture<'_, aos_sandbox::Result<SandboxId>> {
        Box::pin(async { Ok(SandboxId("fake".into())) })
    }
    fn exec<'a>(
        &'a self,
        _id: &'a SandboxId,
        request: ExecRequest,
    ) -> BoxFuture<'a, aos_sandbox::Result<ExecOutput>> {
        self.seen.lock().unwrap().push(request);
        let r = self.result.lock().unwrap().take().unwrap();
        Box::pin(async move { r })
    }
    fn destroy<'a>(&'a self, _id: &'a SandboxId) -> BoxFuture<'a, aos_sandbox::Result<()>> {
        Box::pin(async { Ok(()) })
    }
}

fn ok(code: Option<i32>, stdout: &str, stderr: &str, timed_out: bool) -> ExecOutput {
    ExecOutput {
        exit_code: code,
        stdout: stdout.into(),
        stderr: stderr.into(),
        timed_out,
    }
}

fn ctx() -> ToolContext {
    ToolContext {
        sandbox: SandboxId("s".into()),
        root: std::env::temp_dir(),
        caps: None,
    }
}

#[tokio::test]
async fn bash_passes_argv_and_clamps_timeout() {
    let fake = Fake::new(Ok(ok(Some(0), "out\n", "", false)));
    let tool = Bash::new(fake.clone(), true, 30, 100);
    let r = tool
        .execute(&ctx(), json!({"command": "echo out", "timeout_secs": 5000}))
        .await
        .unwrap();
    assert!(!r.is_error);
    assert_eq!(r.content, "exit code: 0\nstdout:\nout\n");
    {
        let seen = fake.seen.lock().unwrap();
        assert_eq!(seen[0].argv, ["bash", "-c", "echo out"]);
        assert_eq!(seen[0].cwd, std::path::PathBuf::from("."));
        assert_eq!(seen[0].timeout_secs, 100);
    }

    let fake = Fake::new(Ok(ok(Some(0), "", "", false)));
    let tool = Bash::new(fake.clone(), true, 30, 100);
    tool.execute(&ctx(), json!({"command": "true"}))
        .await
        .unwrap();
    assert_eq!(fake.seen.lock().unwrap()[0].timeout_secs, 30);

    let fake = Fake::new(Ok(ok(Some(0), "", "", false)));
    let tool = Bash::new(fake.clone(), true, 30, 100);
    tool.execute(&ctx(), json!({"command": "true", "timeout_secs": 0}))
        .await
        .unwrap();
    assert_eq!(fake.seen.lock().unwrap()[0].timeout_secs, 1);

    let fake = Fake::new(Ok(ok(Some(0), "", "", false)));
    let tool = Bash::new(fake.clone(), true, 30, 100);
    let r = tool
        .execute(&ctx(), json!({"command": "  "}))
        .await
        .unwrap();
    assert!(r.is_error);
    assert!(fake.seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn risk_follows_confinement() {
    let fake = Fake::new(Ok(ok(Some(0), "", "", false)));
    let confined = Bash::new(fake.clone(), true, 30, 100).spec();
    let open = Bash::new(fake, false, 30, 100).spec();
    assert_eq!(confined.name, "bash");
    assert_eq!(confined.risk, Risk::Reversible);
    assert_eq!(open.risk, Risk::Irreversible);
    assert!(open.description.contains("approval"));
    assert!(!confined.description.contains("approval"));
    check_strict_schema(&confined.input_schema).unwrap();
}

#[tokio::test]
async fn nonzero_exit_is_error() {
    let fake = Fake::new(Ok(ok(Some(2), "o", "e", false)));
    let tool = Bash::new(fake, true, 30, 100);
    let r = tool.execute(&ctx(), json!({"command": "x"})).await.unwrap();
    assert!(r.is_error);
    assert_eq!(r.content, "exit code: 2\nstdout:\no\nstderr:\ne");

    let fake = Fake::new(Ok(ok(None, "", "", true)));
    let tool = Bash::new(fake, true, 30, 100);
    let r = tool
        .execute(&ctx(), json!({"command": "x", "timeout_secs": 7}))
        .await
        .unwrap();
    assert!(r.is_error);
    assert!(r.content.starts_with("timed out after 7 s"));
}

#[tokio::test]
async fn sandbox_failure_is_tool_error() {
    let fake = Fake::new(Err(Error::NotFound(SandboxId("s".into()))));
    let tool = Bash::new(fake, true, 30, 100);
    let r = tool.execute(&ctx(), json!({"command": "x"})).await.unwrap();
    assert!(r.is_error);
    assert!(r.content.starts_with("sandbox error: "));
}

#[tokio::test]
async fn bash_runs_in_local_sandbox() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let sb = Arc::new(LocalSandbox::default());
    let id = sb
        .create(SandboxSpec {
            repo: root.clone(),
            base_rev: None,
            confinement: Confinement::None,
            network: true,
            max_memory_bytes: None,
            worktree: None,
        })
        .await
        .unwrap();
    let tool = Bash::new(sb, false, 30, 60);
    let ctx = ToolContext {
        sandbox: id,
        root: root.clone(),
        caps: None,
    };
    let r = tool
        .execute(&ctx, json!({"command": "echo hi > f && cat f"}))
        .await
        .unwrap();
    assert!(!r.is_error, "{}", r.content);
    assert!(r.content.contains("hi"));
    assert!(root.join("f").exists());
}

#[test]
fn write_targets_come_from_the_shell_policy_or_are_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::create_dir(root.join("src")).unwrap();
    let ctx = ToolContext {
        sandbox: SandboxId("s".into()),
        root,
        caps: None,
    };
    for confined in [false, true] {
        let bash = Bash::new(Fake::new(Ok(ok(Some(0), "", "", false))), confined, 10, 60)
            .with_allow(vec!["cargo fmt".into()]);
        let targets = |command: &str| bash.write_targets(&json!({"command": command}), &ctx);
        assert_eq!(
            targets("echo x > src/b.rs && touch a.txt"),
            WriteTargets::Inferred(vec!["a.txt".into(), "src/b.rs".into()])
        );
        assert_eq!(targets("ls -la"), WriteTargets::Inferred(vec![]));
        assert_eq!(targets("cargo test"), WriteTargets::Unknown);
        assert_eq!(targets("cargo fmt"), WriteTargets::Unknown);
        assert_eq!(targets("echo $HOME > a"), WriteTargets::Unknown);
        assert_eq!(
            bash.write_targets(&json!({"cmd": "ls"}), &ctx),
            WriteTargets::Unknown
        );
    }
}
