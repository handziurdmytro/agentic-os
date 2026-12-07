#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::sync::Arc;

use aos_core::{BoxFuture, TaskNode};
use aos_harness::approval::{ApprovalRequest, Approver};
use aos_sandbox::{ExecRequest, Sandbox, SandboxId};
use aos_tools::{Risk, shell_policy};
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error(transparent)]
    Sandbox(#[from] aos_sandbox::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

pub const DEFAULT_TIMEOUT_SECS: u64 = 300;
const TAIL_BYTES: usize = 2048;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckResult {
    pub command: String,
    pub passed: bool,
    pub output_tail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Verdict {
    pub passed: bool,
    pub checks: Vec<CheckResult>,
    pub judge: Option<String>,
    pub reason: String,
}

pub trait Verifier: Send + Sync {
    fn verify<'a>(
        &'a self,
        node: &'a TaskNode,
        sandbox: &'a SandboxId,
    ) -> BoxFuture<'a, Result<Verdict>>;
}

#[derive(Clone)]
pub struct Unconfined {
    pub workdir: PathBuf,
    pub allow: Vec<String>,
    pub approver: Option<Arc<dyn Approver>>,
}

pub struct CommandVerifier {
    sandbox: Arc<dyn Sandbox>,
    timeout_secs: u64,
    unconfined: Option<Unconfined>,
}

impl CommandVerifier {
    pub fn new(sandbox: Arc<dyn Sandbox>) -> Self {
        Self {
            sandbox,
            timeout_secs: DEFAULT_TIMEOUT_SECS,
            unconfined: None,
        }
    }

    #[must_use]
    pub fn unconfined(mut self, policy: Unconfined) -> Self {
        self.unconfined = Some(policy);
        self
    }

    async fn needs_approval(&self, node: &TaskNode, index: usize, command: &str) -> Option<String> {
        let policy = self.unconfined.as_ref()?;
        let (risk, reason) = shell_policy::classify(command, &policy.workdir, &policy.allow);
        if risk != Risk::Irreversible {
            return None;
        }
        let approved = match &policy.approver {
            Some(approver) => {
                let req = ApprovalRequest {
                    call_id: format!("verify-{}-{}", node.id, index + 1),
                    tool: "verify".to_owned(),
                    input: json!({ "command": command }),
                    risk,
                    reason: reason.clone(),
                };
                approver.approve(&req).await
            }
            None => false,
        };
        (!approved).then_some(reason)
    }

    #[must_use]
    pub fn with_timeout_secs(mut self, secs: u64) -> Self {
        self.timeout_secs = secs.max(1);
        self
    }

    async fn check(&self, sandbox: &SandboxId, command: &str) -> Result<(CheckResult, String)> {
        let out = self
            .sandbox
            .exec(
                sandbox,
                ExecRequest {
                    argv: vec!["sh".into(), "-c".into(), command.to_owned()],
                    cwd: PathBuf::from("."),
                    timeout_secs: self.timeout_secs,
                },
            )
            .await?;
        let passed = out.exit_code == Some(0) && !out.timed_out;
        let status = if out.timed_out {
            format!("timed out after {} s", self.timeout_secs)
        } else {
            match out.exit_code {
                Some(code) => format!("exited {code}"),
                None => "killed by a signal".to_owned(),
            }
        };
        let mut combined = out.stdout;
        if !combined.is_empty() && !out.stderr.is_empty() && !combined.ends_with('\n') {
            combined.push('\n');
        }
        combined.push_str(&out.stderr);
        Ok((
            CheckResult {
                command: command.to_owned(),
                passed,
                output_tail: tail(&combined, TAIL_BYTES).to_owned(),
            },
            status,
        ))
    }
}

pub fn tail(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut start = s.len() - max_bytes;
    while !s.is_char_boundary(start) {
        start += 1;
    }
    &s[start..]
}

impl Verifier for CommandVerifier {
    fn verify<'a>(
        &'a self,
        node: &'a TaskNode,
        sandbox: &'a SandboxId,
    ) -> BoxFuture<'a, Result<Verdict>> {
        Box::pin(async move {
            if node.verify.is_empty() {
                return Ok(Verdict {
                    passed: false,
                    checks: Vec::new(),
                    judge: None,
                    reason: "the node has no verify commands".to_owned(),
                });
            }
            let mut checks = Vec::with_capacity(node.verify.len());
            for (index, command) in node.verify.iter().enumerate() {
                if let Some(why) = self.needs_approval(node, index, command).await {
                    checks.push(CheckResult {
                        command: command.clone(),
                        passed: false,
                        output_tail: String::new(),
                    });
                    return Ok(Verdict {
                        passed: false,
                        checks,
                        judge: None,
                        reason: format!("verify command needs approval: {why}"),
                    });
                }
                let (check, status) = self.check(sandbox, command).await?;
                if !check.passed {
                    let reason = format!(
                        "verify command `{command}` {status}; output tail:\n{}",
                        check.output_tail
                    );
                    checks.push(check);
                    return Ok(Verdict {
                        passed: false,
                        checks,
                        judge: None,
                        reason,
                    });
                }
                checks.push(check);
            }
            Ok(Verdict {
                passed: true,
                checks,
                judge: None,
                reason: String::new(),
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aos_core::{Budget, Complexity, NodeId, Risk, Scope};
    use aos_sandbox::{Confinement, LocalSandbox, SandboxSpec};

    fn node(verify: &[&str]) -> TaskNode {
        TaskNode {
            id: NodeId::new("n1").unwrap(),
            title: "t".into(),
            kind: "agent".into(),
            goal: "g".into(),
            acceptance: vec!["a".into()],
            scope: Scope::default(),
            deps: vec![],
            complexity: Complexity::new(1).unwrap(),
            risk: Risk::Low,
            verify: verify.iter().map(|s| (*s).to_owned()).collect(),
            kb_refs: vec![],
            budget: Budget::default(),
        }
    }

    async fn setup() -> (tempfile::TempDir, CommandVerifier, SandboxId) {
        let dir = tempfile::tempdir().unwrap();
        let sandbox = Arc::new(LocalSandbox::default());
        let id = sandbox
            .create(SandboxSpec {
                repo: dir.path().to_path_buf(),
                base_rev: None,
                confinement: Confinement::None,
                network: false,
                max_memory_bytes: None,
            })
            .await
            .unwrap();
        (dir, CommandVerifier::new(sandbox), id)
    }

    #[tokio::test]
    async fn passes_when_every_command_exits_zero() {
        let (dir, v, id) = setup().await;
        std::fs::write(dir.path().join("a.txt"), "hello").unwrap();
        let verdict = v
            .verify(&node(&["test -f a.txt", "grep -q hello a.txt"]), &id)
            .await
            .unwrap();
        assert!(verdict.passed, "{verdict:?}");
        assert_eq!(verdict.checks.len(), 2);
        assert!(verdict.reason.is_empty());
    }

    #[tokio::test]
    async fn first_failure_is_the_reason() {
        let (_dir, v, id) = setup().await;
        let verdict = v
            .verify(
                &node(&["true", "echo boom >&2; exit 3", "test -f never"]),
                &id,
            )
            .await
            .unwrap();
        assert!(!verdict.passed);
        assert_eq!(verdict.checks.len(), 2);
        assert!(verdict.reason.contains("exit 3"), "{}", verdict.reason);
        assert!(verdict.reason.contains("exited 3"), "{}", verdict.reason);
        assert!(verdict.checks[1].output_tail.contains("boom"));
    }

    #[tokio::test]
    async fn timeout_fails_the_check() {
        let (_dir, v, id) = setup().await;
        let v = v.with_timeout_secs(1);
        let verdict = v.verify(&node(&["sleep 5"]), &id).await.unwrap();
        assert!(!verdict.passed);
        assert!(verdict.reason.contains("timed out"), "{}", verdict.reason);
    }

    #[tokio::test]
    async fn empty_verify_fails() {
        let (_dir, v, id) = setup().await;
        let verdict = v.verify(&node(&[]), &id).await.unwrap();
        assert!(!verdict.passed && !verdict.reason.is_empty());
    }

    struct Recorder {
        answer: bool,
        seen: std::sync::Mutex<Vec<ApprovalRequest>>,
    }

    impl Approver for Recorder {
        fn approve<'a>(&'a self, req: &'a ApprovalRequest) -> BoxFuture<'a, bool> {
            self.seen.lock().unwrap().push(req.clone());
            let answer = self.answer;
            Box::pin(async move { answer })
        }
    }

    async fn unconfined(
        answer: bool,
    ) -> (tempfile::TempDir, CommandVerifier, SandboxId, Arc<Recorder>) {
        let (dir, v, id) = setup().await;
        let rec = Arc::new(Recorder {
            answer,
            seen: std::sync::Mutex::new(Vec::new()),
        });
        let v = v.unconfined(Unconfined {
            workdir: dir.path().canonicalize().unwrap(),
            allow: Vec::new(),
            approver: Some(rec.clone()),
        });
        (dir, v, id, rec)
    }

    #[tokio::test]
    async fn unconfined_irreversible_command_denied_is_not_run() {
        let (dir, v, id, rec) = unconfined(false).await;
        let verdict = v
            .verify(&node(&["curl x; touch ran.txt"]), &id)
            .await
            .unwrap();
        assert!(!verdict.passed);
        assert!(
            verdict
                .reason
                .starts_with("verify command needs approval: "),
            "{}",
            verdict.reason
        );
        assert!(!dir.path().join("ran.txt").exists());
        let seen = rec.seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].tool, "verify");
        assert_eq!(seen[0].risk, aos_tools::Risk::Irreversible);
        assert_eq!(seen[0].input["command"], "curl x; touch ran.txt");
    }

    #[tokio::test]
    async fn unconfined_without_approver_fails_closed() {
        let (dir, v, id) = setup().await;
        let v = v.unconfined(Unconfined {
            workdir: dir.path().canonicalize().unwrap(),
            allow: Vec::new(),
            approver: None,
        });
        let verdict = v.verify(&node(&["curl x"]), &id).await.unwrap();
        assert!(!verdict.passed);
        assert!(verdict.reason.contains("needs approval"));
    }

    #[tokio::test]
    async fn unconfined_read_only_command_runs_without_approval() {
        let (dir, v, id, rec) = unconfined(false).await;
        std::fs::write(dir.path().join("a.txt"), "x").unwrap();
        let verdict = v.verify(&node(&["test -f a.txt"]), &id).await.unwrap();
        assert!(verdict.passed, "{verdict:?}");
        assert!(rec.seen.lock().unwrap().is_empty());
    }

    #[test]
    fn tail_keeps_last_bytes_on_char_boundary() {
        assert_eq!(tail("abc", 5), "abc");
        assert_eq!(tail("abcdef", 2), "ef");
        assert_eq!(tail("aé", 1), "");
        assert_eq!(tail("aéb", 2), "b");
    }
}
