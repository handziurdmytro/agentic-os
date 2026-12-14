#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::sync::Arc;

use aos_core::{BoxFuture, TaskNode};
use aos_harness::approval::{ApprovalRequest, Approver};
use aos_model::{Decider, Decision, DecisionValue, Question, SpendError};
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
pub const DEFAULT_JUDGE_THRESHOLD: f64 = 0.5;
pub const UNCERTAIN_BAND: (f64, f64) = (0.35, 0.65);
pub const FORMAT_COMMAND: &str = "cargo fmt";
pub const JUDGE_SKIPPED_BUDGET: &str = "verify commands passed; judge skipped: budget";
const TAIL_BYTES: usize = 2048;

fn p_yes(d: &Decision) -> f64 {
    match d.value {
        DecisionValue::Yes(_) => d.probability,
        _ => 0.0,
    }
}
const DIFF_BYTES: usize = 12_000;
const DIFF_COMMAND: &str = "git status --short 2>/dev/null; git diff --no-color 2>/dev/null";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckResult {
    pub command: String,
    pub passed: bool,
    pub output_tail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Verdict {
    pub passed: bool,
    pub checks: Vec<CheckResult>,
    pub judge: Option<String>,
    pub reason: String,
    #[serde(default)]
    pub decisions: Vec<Decision>,
}

impl Verdict {
    fn fail(checks: Vec<CheckResult>, reason: String) -> Self {
        Self {
            passed: false,
            checks,
            judge: None,
            reason,
            decisions: Vec::new(),
        }
    }
}

pub trait Verifier: Send + Sync {
    fn verify<'a>(
        &'a self,
        node: &'a TaskNode,
        sandbox: &'a SandboxId,
    ) -> BoxFuture<'a, Result<Verdict>>;

    fn format<'a>(
        &'a self,
        _node: &'a TaskNode,
        _sandbox: &'a SandboxId,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async { Ok(()) })
    }
}

#[derive(Clone)]
pub struct Unconfined {
    pub workdir: PathBuf,
    pub allow: Vec<String>,
    pub approver: Option<Arc<dyn Approver>>,
}

#[derive(Clone)]
pub struct Judge {
    pub decider: Arc<dyn Decider>,
    pub high_risk: Arc<dyn Decider>,
    pub threshold: f64,
    pub second: Option<Arc<dyn Decider>>,
}

pub struct CommandVerifier {
    sandbox: Arc<dyn Sandbox>,
    timeout_secs: u64,
    unconfined: Option<Unconfined>,
    judge: Option<Judge>,
}

impl CommandVerifier {
    pub fn new(sandbox: Arc<dyn Sandbox>) -> Self {
        Self {
            sandbox,
            timeout_secs: DEFAULT_TIMEOUT_SECS,
            unconfined: None,
            judge: None,
        }
    }

    #[must_use]
    pub fn with_judge(
        mut self,
        decider: Arc<dyn Decider>,
        threshold: f64,
        high_risk: Arc<dyn Decider>,
    ) -> Self {
        self.judge = Some(Judge {
            decider,
            high_risk,
            threshold,
            second: None,
        });
        self
    }

    #[must_use]
    pub fn with_second_opinion(mut self, second: Arc<dyn Decider>) -> Self {
        if let Some(j) = self.judge.as_mut() {
            j.second = Some(second);
        }
        self
    }

    async fn diff(&self, sandbox: &SandboxId) -> Result<String> {
        let out = self
            .sandbox
            .exec(
                sandbox,
                ExecRequest {
                    argv: vec!["sh".into(), "-c".into(), DIFF_COMMAND.to_owned()],
                    cwd: PathBuf::from("."),
                    timeout_secs: self.timeout_secs,
                },
            )
            .await?;
        Ok(head(&out.stdout, DIFF_BYTES).to_owned())
    }

    async fn judge(
        &self,
        judge: &Judge,
        node: &TaskNode,
        sandbox: &SandboxId,
        checks: Vec<CheckResult>,
    ) -> Result<Verdict> {
        let decider = if node.risk == aos_core::Risk::High {
            &judge.high_risk
        } else {
            &judge.decider
        };
        let diff = self.diff(sandbox).await?;
        let mut evidence = vec![format!("Task goal:\n{}", node.goal)];
        for c in &checks {
            evidence.push(format!(
                "Verify command `{}` passed; output tail:\n{}",
                c.command, c.output_tail
            ));
        }
        evidence.push(format!(
            "Working tree changes (git status and diff):\n{diff}"
        ));
        let questions: Vec<Question> = node
            .acceptance
            .iter()
            .enumerate()
            .map(|(i, item)| {
                Question::yes_no(
                    format!("accept-{}", i + 1),
                    format!(
                        "Does the work shown in the evidence meet this acceptance criterion: {item}"
                    ),
                    "the criterion is met",
                    "the criterion is not met or the evidence does not show it",
                    evidence.clone(),
                )
            })
            .collect();
        let answers =
            futures_util::future::join_all(questions.iter().map(|q| decider.decide(q))).await;
        let second = judge
            .second
            .as_ref()
            .filter(|_| node.risk != aos_core::Risk::High);
        let mut decisions = Vec::with_capacity(answers.len());
        let mut failed = Vec::new();
        let mut unaffordable = false;
        for ((q, item), answer) in questions.iter().zip(&node.acceptance).zip(answers) {
            match answer {
                Ok(d) => {
                    let first = p_yes(&d);
                    decisions.push(d);
                    let mut note = format!("P(yes) {first:.2}");
                    let mut final_p = first;
                    if let Some(second) = second
                        && (UNCERTAIN_BAND.0..=UNCERTAIN_BAND.1).contains(&first)
                        && let Ok(again) = second.decide(q).await
                    {
                        final_p = p_yes(&again);
                        note = format!(
                            "P(yes) {first:.2} from {}, {final_p:.2} from {}",
                            decider.name(),
                            second.name()
                        );
                        decisions.push(again);
                    }
                    if final_p < judge.threshold {
                        failed.push(format!("{} ({item}): {note}", q.name));
                    }
                }
                Err(aos_model::Error::Spend(SpendError::BudgetExceeded { .. })) => {
                    unaffordable = true;
                }
                Err(e) => failed.push(format!("{} ({item}): judge unavailable: {e}", q.name)),
            }
        }
        let passed = failed.is_empty() && !unaffordable;
        Ok(Verdict {
            passed,
            checks,
            judge: Some(decider.name().to_owned()),
            reason: if passed {
                String::new()
            } else if unaffordable {
                JUDGE_SKIPPED_BUDGET.to_owned()
            } else {
                format!("the judge rejected: {}", failed.join("; "))
            },
            decisions,
        })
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

pub fn head(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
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
    fn format<'a>(
        &'a self,
        node: &'a TaskNode,
        sandbox: &'a SandboxId,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            if self.needs_approval(node, 0, FORMAT_COMMAND).await.is_some() {
                return Ok(());
            }
            self.check(sandbox, FORMAT_COMMAND).await?;
            Ok(())
        })
    }

    fn verify<'a>(
        &'a self,
        node: &'a TaskNode,
        sandbox: &'a SandboxId,
    ) -> BoxFuture<'a, Result<Verdict>> {
        Box::pin(async move {
            if node.verify.is_empty() {
                return Ok(Verdict::fail(
                    Vec::new(),
                    "the node has no verify commands".to_owned(),
                ));
            }
            let mut checks = Vec::with_capacity(node.verify.len());
            for (index, command) in node.verify.iter().enumerate() {
                if let Some(why) = self.needs_approval(node, index, command).await {
                    checks.push(CheckResult {
                        command: command.clone(),
                        passed: false,
                        output_tail: String::new(),
                    });
                    return Ok(Verdict::fail(
                        checks,
                        format!("verify command needs approval: {why}"),
                    ));
                }
                let (check, status) = self.check(sandbox, command).await?;
                if !check.passed {
                    let reason = format!(
                        "verify command `{command}` {status}; output tail:\n{}",
                        check.output_tail
                    );
                    checks.push(check);
                    return Ok(Verdict::fail(checks, reason));
                }
                checks.push(check);
            }
            if let Some(judge) = &self.judge
                && !node.acceptance.is_empty()
            {
                return self.judge(judge, node, sandbox, checks).await;
            }
            Ok(Verdict {
                passed: true,
                checks,
                judge: None,
                reason: String::new(),
                decisions: Vec::new(),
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
                worktree: None,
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

    fn judged(
        p_yes: f64,
    ) -> (
        Arc<aos_model::decide::FakeDecider>,
        Arc<aos_model::decide::FakeDecider>,
    ) {
        (
            Arc::new(aos_model::decide::FakeDecider::yes_with(
                "low",
                p_yes,
                aos_core::MicroUsd(2),
            )),
            Arc::new(aos_model::decide::FakeDecider::yes_with(
                "high",
                0.99,
                aos_core::MicroUsd(5),
            )),
        )
    }

    #[tokio::test]
    async fn judge_asks_one_question_per_acceptance_item() {
        let (_dir, v, id) = setup().await;
        let (low, high) = judged(0.8);
        let v = v.with_judge(low.clone(), DEFAULT_JUDGE_THRESHOLD, high.clone());
        let mut n = node(&["echo built"]);
        n.acceptance = vec!["a".into(), "b".into()];
        let verdict = v.verify(&n, &id).await.unwrap();
        assert!(verdict.passed, "{verdict:?}");
        assert_eq!(verdict.judge.as_deref(), Some("low"));
        assert_eq!(verdict.decisions.len(), 2);
        let asked = low.questions();
        assert_eq!(asked.len(), 2);
        assert_eq!(asked[0].name, "accept-1");
        assert!(asked[0].prompt.ends_with(": a"));
        assert!(asked[0].evidence.iter().any(|e| e.contains("built")));
        assert!(high.questions().is_empty());
    }

    #[tokio::test]
    async fn judge_below_threshold_fails_and_high_risk_uses_other_decider() {
        let (_dir, v, id) = setup().await;
        let (low, high) = judged(0.3);
        let v = v.with_judge(low.clone(), DEFAULT_JUDGE_THRESHOLD, high.clone());
        let verdict = v.verify(&node(&["true"]), &id).await.unwrap();
        assert!(!verdict.passed);
        assert!(verdict.reason.contains("P(yes) 0.30"), "{}", verdict.reason);
        let mut risky = node(&["true"]);
        risky.risk = Risk::High;
        let verdict = v.verify(&risky, &id).await.unwrap();
        assert!(verdict.passed, "{verdict:?}");
        assert_eq!(verdict.judge.as_deref(), Some("high"));
    }

    #[tokio::test]
    async fn judge_error_fails_and_failed_command_skips_judge() {
        let (_dir, v, id) = setup().await;
        let broken = Arc::new(aos_model::decide::FakeDecider::new("broken", |_| {
            Err(aos_model::Error::Busy("429".into()))
        }));
        let v = v.with_judge(broken.clone(), DEFAULT_JUDGE_THRESHOLD, broken.clone());
        let verdict = v.verify(&node(&["true"]), &id).await.unwrap();
        assert!(!verdict.passed);
        assert!(
            verdict.reason.contains("judge unavailable"),
            "{}",
            verdict.reason
        );
        let before = broken.questions().len();
        let verdict = v.verify(&node(&["false"]), &id).await.unwrap();
        assert!(!verdict.passed);
        assert_eq!(broken.questions().len(), before);
    }

    #[tokio::test]
    async fn judge_refused_by_the_budget_is_skipped_and_not_verified() {
        let (_dir, v, id) = setup().await;
        let poor = Arc::new(aos_model::decide::FakeDecider::new("poor", |_| {
            Err(aos_model::Error::Spend(SpendError::BudgetExceeded {
                cap: aos_core::MicroUsd(10),
                spent: aos_core::MicroUsd(10),
                requested: aos_core::MicroUsd(5),
            }))
        }));
        let v = v.with_judge(poor.clone(), DEFAULT_JUDGE_THRESHOLD, poor);
        let verdict = v.verify(&node(&["true"]), &id).await.unwrap();
        assert!(!verdict.passed);
        assert_eq!(verdict.reason, JUDGE_SKIPPED_BUDGET);
        assert_eq!(verdict.checks.len(), 1);
        assert!(verdict.checks[0].passed);
    }

    #[tokio::test]
    async fn uncertain_answer_is_settled_by_the_second_opinion() {
        let (_dir, v, id) = setup().await;
        let (low, high) = judged(0.46);
        let second = Arc::new(aos_model::decide::FakeDecider::yes_with(
            "second",
            0.82,
            aos_core::MicroUsd(3),
        ));
        let v = v
            .with_judge(low.clone(), DEFAULT_JUDGE_THRESHOLD, high.clone())
            .with_second_opinion(second.clone());
        let verdict = v.verify(&node(&["true"]), &id).await.unwrap();
        assert!(verdict.passed, "{verdict:?}");
        assert_eq!(second.questions().len(), 1);
        assert_eq!(verdict.decisions.len(), 2);
        let refuse = Arc::new(aos_model::decide::FakeDecider::yes_with(
            "second",
            0.2,
            aos_core::MicroUsd(3),
        ));
        let (low, high) = judged(0.6);
        let (_dir, v, id) = setup().await;
        let v = v
            .with_judge(low, DEFAULT_JUDGE_THRESHOLD, high)
            .with_second_opinion(refuse);
        let verdict = v.verify(&node(&["true"]), &id).await.unwrap();
        assert!(!verdict.passed);
        assert!(
            verdict.reason.contains("0.60 from low, 0.20 from second"),
            "{}",
            verdict.reason
        );
    }

    #[tokio::test]
    async fn confident_or_high_risk_answers_skip_the_second_opinion() {
        let (_dir, v, id) = setup().await;
        let second = Arc::new(aos_model::decide::FakeDecider::yes_with(
            "second",
            0.99,
            aos_core::MicroUsd(3),
        ));
        let (low, high) = judged(0.3);
        let v = v
            .with_judge(low, DEFAULT_JUDGE_THRESHOLD, high)
            .with_second_opinion(second.clone());
        let verdict = v.verify(&node(&["true"]), &id).await.unwrap();
        assert!(!verdict.passed);
        let mut risky = node(&["true"]);
        risky.risk = Risk::High;
        assert!(v.verify(&risky, &id).await.unwrap().passed);
        assert!(second.questions().is_empty());
    }

    #[test]
    fn head_keeps_first_bytes_on_char_boundary() {
        assert_eq!(head("abc", 5), "abc");
        assert_eq!(head("aé", 2), "a");
    }

    #[test]
    fn tail_keeps_last_bytes_on_char_boundary() {
        assert_eq!(tail("abc", 5), "abc");
        assert_eq!(tail("abcdef", 2), "ef");
        assert_eq!(tail("aé", 1), "");
        assert_eq!(tail("aéb", 2), "b");
    }
}
