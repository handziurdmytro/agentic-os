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
const DIFF_COMMAND: &str = "git status --short && git diff --no-color";
pub const CRITERION_COMMANDS: [&str; 11] = [
    "cargo tree",
    "cargo check",
    "cargo test",
    "cargo clippy",
    "cargo metadata",
    "rg",
    "grep",
    "git diff",
    "git log",
    "git show",
    "git status",
];
pub const SHELL_METACHARS: [char; 11] = [';', '&', '|', '>', '<', '$', '`', '\n', '\r', '(', ')'];
pub const FORBIDDEN_FLAGS: [&str; 4] = ["--pre", "--output", "--ext-diff", "--config"];
pub const MAX_CRITERION_COMMANDS_PER_ITEM: usize = 3;
pub const MAX_CRITERION_COMMANDS_PER_NODE: usize = 6;

pub fn criterion_commands(item: &str) -> Vec<String> {
    let parts: Vec<&str> = item.split('`').collect();
    let mut out: Vec<String> = Vec::new();
    for (i, part) in parts.iter().enumerate() {
        if i % 2 == 0 || i + 1 == parts.len() {
            continue;
        }
        let span = part.trim();
        if is_runnable(span) && !out.iter().any(|c| c == span) {
            out.push(span.to_owned());
        }
    }
    out
}

fn is_runnable(span: &str) -> bool {
    if span.is_empty() || span.contains(SHELL_METACHARS) {
        return false;
    }
    let words: Vec<&str> = span.split_whitespace().collect();
    let allowed = CRITERION_COMMANDS.iter().any(|prefix| {
        let p: Vec<&str> = prefix.split_whitespace().collect();
        words.len() >= p.len() && words[..p.len()] == p[..]
    });
    allowed
        && !words
            .iter()
            .any(|w| FORBIDDEN_FLAGS.iter().any(|f| w.starts_with(f)))
}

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

    async fn diff(&self, sandbox: &SandboxId) -> String {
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
            .await;
        let why = match out {
            Ok(out) if out.exit_code == Some(0) && !out.timed_out => {
                return format!(
                    "Working tree changes (git status and diff):\n{}",
                    head(&out.stdout, DIFF_BYTES)
                );
            }
            Ok(out) if out.timed_out => format!("timed out after {} s", self.timeout_secs),
            Ok(out) => {
                let stderr = tail(out.stderr.trim(), TAIL_BYTES);
                if stderr.is_empty() {
                    match out.exit_code {
                        Some(code) => format!("exited {code}"),
                        None => "killed by a signal".to_owned(),
                    }
                } else {
                    stderr.to_owned()
                }
            }
            Err(e) => e.to_string(),
        };
        tracing::warn!(sandbox = %sandbox.0, reason = %why, "judge diff unavailable");
        format!("Working tree changes unavailable: {why}")
    }

    async fn criterion_evidence(
        &self,
        node: &TaskNode,
        sandbox: &SandboxId,
        checks: &[CheckResult],
    ) -> Vec<Vec<String>> {
        let mut ran: Vec<(String, String)> = Vec::new();
        let mut out = Vec::with_capacity(node.acceptance.len());
        for item in &node.acceptance {
            let mut evidence = Vec::new();
            let mut used = 0;
            for command in criterion_commands(item) {
                if let Some(c) = checks.iter().find(|c| c.command.trim() == command) {
                    evidence.push(format!(
                        "Command `{command}` from this criterion is a verify command that passed; output tail:\n{}",
                        c.output_tail
                    ));
                    continue;
                }
                if used >= MAX_CRITERION_COMMANDS_PER_ITEM {
                    break;
                }
                if let Some((_, e)) = ran.iter().find(|(c, _)| *c == command) {
                    evidence.push(e.clone());
                    used += 1;
                    continue;
                }
                if ran.len() >= MAX_CRITERION_COMMANDS_PER_NODE
                    || self.irreversible_unconfined(&command)
                {
                    continue;
                }
                let e = match self.check(sandbox, &command).await {
                    Ok((check, status)) => format!(
                        "Command `{command}` from this criterion {status}; output tail:\n{}",
                        check.output_tail
                    ),
                    Err(err) => {
                        tracing::warn!(command = %command, error = %err, "criterion command failed to run");
                        format!("Command `{command}` from this criterion could not run: {err}")
                    }
                };
                ran.push((command, e.clone()));
                evidence.push(e);
                used += 1;
            }
            out.push(evidence);
        }
        out
    }

    fn irreversible_unconfined(&self, command: &str) -> bool {
        self.unconfined.as_ref().is_some_and(|policy| {
            shell_policy::classify(command, &policy.workdir, &policy.allow).0 == Risk::Irreversible
        })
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
        let diff = self.diff(sandbox).await;
        let per_item = self.criterion_evidence(node, sandbox, &checks).await;
        let mut evidence = vec![format!("Task goal:\n{}", node.goal)];
        for c in &checks {
            evidence.push(format!(
                "Verify command `{}` passed; output tail:\n{}",
                c.command, c.output_tail
            ));
        }
        evidence.push(diff);
        let questions: Vec<Question> = node
            .acceptance
            .iter()
            .zip(per_item)
            .enumerate()
            .map(|(i, (item, extra))| {
                let mut evidence = evidence.clone();
                evidence.extend(extra);
                Question::yes_no(
                    format!("accept-{}", i + 1),
                    format!(
                        "Does the work shown in the evidence meet this acceptance criterion: {item}"
                    ),
                    "the criterion is met",
                    "the criterion is not met or the evidence does not show it",
                    evidence,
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

    type Respond = fn(&str) -> aos_sandbox::Result<aos_sandbox::ExecOutput>;

    struct Scripted {
        seen: std::sync::Mutex<Vec<String>>,
        respond: Respond,
    }

    impl Sandbox for Scripted {
        fn create(&self, _spec: SandboxSpec) -> BoxFuture<'_, aos_sandbox::Result<SandboxId>> {
            Box::pin(async { Ok(SandboxId("scripted".into())) })
        }

        fn exec<'a>(
            &'a self,
            _id: &'a SandboxId,
            request: ExecRequest,
        ) -> BoxFuture<'a, aos_sandbox::Result<aos_sandbox::ExecOutput>> {
            let command = request.argv.get(2).cloned().unwrap_or_default();
            self.seen.lock().unwrap().push(command.clone());
            let out = (self.respond)(&command);
            Box::pin(async move { out })
        }

        fn destroy<'a>(&'a self, _id: &'a SandboxId) -> BoxFuture<'a, aos_sandbox::Result<()>> {
            Box::pin(async { Ok(()) })
        }
    }

    fn ok(stdout: &str) -> aos_sandbox::Result<aos_sandbox::ExecOutput> {
        Ok(aos_sandbox::ExecOutput {
            exit_code: Some(0),
            stdout: stdout.to_owned(),
            stderr: String::new(),
            timed_out: false,
        })
    }

    fn scripted(
        respond: Respond,
    ) -> (
        Arc<Scripted>,
        CommandVerifier,
        Arc<aos_model::decide::FakeDecider>,
    ) {
        let sb = Arc::new(Scripted {
            seen: std::sync::Mutex::new(Vec::new()),
            respond,
        });
        let (low, high) = judged(0.9);
        let v =
            CommandVerifier::new(sb.clone()).with_judge(low.clone(), DEFAULT_JUDGE_THRESHOLD, high);
        (sb, v, low)
    }

    fn sid() -> SandboxId {
        SandboxId("scripted".into())
    }

    #[tokio::test]
    async fn failing_diff_is_reported_not_hidden() {
        let (_sb, v, low) = scripted(|c| {
            if c == DIFF_COMMAND {
                Ok(aos_sandbox::ExecOutput {
                    exit_code: Some(128),
                    stdout: String::new(),
                    stderr: "fatal: gitfile does not point to a valid repository\n".into(),
                    timed_out: false,
                })
            } else {
                ok("")
            }
        });
        v.verify(&node(&["true"]), &sid()).await.unwrap();
        let q = &low.questions()[0];
        assert!(
            q.evidence.iter().any(|e| e
                == "Working tree changes unavailable: fatal: gitfile does not point to a valid repository"),
            "{:?}",
            q.evidence
        );
        assert!(
            !q.evidence
                .iter()
                .any(|e| e.starts_with("Working tree changes ("))
        );
    }

    #[tokio::test]
    async fn diff_exec_error_is_reported_not_fatal() {
        let (_sb, v, low) = scripted(|c| {
            if c == DIFF_COMMAND {
                Err(aos_sandbox::Error::Unavailable("gone".into()))
            } else {
                ok("")
            }
        });
        let verdict = v.verify(&node(&["true"]), &sid()).await.unwrap();
        assert!(verdict.passed, "{verdict:?}");
        let q = &low.questions()[0];
        assert!(
            q.evidence
                .iter()
                .any(|e| e.starts_with("Working tree changes unavailable: ") && e.contains("gone")),
            "{:?}",
            q.evidence
        );
    }

    #[tokio::test]
    async fn successful_diff_is_evidence() {
        let (_sb, v, low) = scripted(|c| {
            if c == DIFF_COMMAND {
                ok(" M f.txt\n+changed\n")
            } else {
                ok("")
            }
        });
        v.verify(&node(&["true"]), &sid()).await.unwrap();
        let q = &low.questions()[0];
        assert!(
            q.evidence
                .iter()
                .any(|e| e == "Working tree changes (git status and diff):\n M f.txt\n+changed\n"),
            "{:?}",
            q.evidence
        );
    }

    #[tokio::test]
    async fn criterion_command_output_goes_to_its_own_item_only() {
        let (sb, v, low) = scripted(|c| match c {
            "cargo tree -p aos-core -e normal" => Ok(aos_sandbox::ExecOutput {
                exit_code: Some(1),
                stdout: "aos-core v0.1.0\n├── serde v1\n".into(),
                stderr: String::new(),
                timed_out: false,
            }),
            _ => ok(""),
        });
        let mut n = node(&["true"]);
        n.acceptance = vec![
            "`cargo tree -p aos-core -e normal` still shows only serde".into(),
            "the README mentions it".into(),
        ];
        let verdict = v.verify(&n, &sid()).await.unwrap();
        assert!(verdict.passed, "{verdict:?}");
        let asked = low.questions();
        let first = asked.iter().find(|q| q.name == "accept-1").unwrap();
        let second = asked.iter().find(|q| q.name == "accept-2").unwrap();
        assert!(
            first.evidence.iter().any(|e| e
                == "Command `cargo tree -p aos-core -e normal` from this criterion exited 1; output tail:\naos-core v0.1.0\n├── serde v1\n"),
            "{:?}",
            first.evidence
        );
        assert!(!second.evidence.iter().any(|e| e.contains("cargo tree")));
        let seen = sb.seen.lock().unwrap();
        assert_eq!(
            seen.iter()
                .filter(|c| *c == "cargo tree -p aos-core -e normal")
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn unsafe_or_unlisted_spans_are_not_run() {
        let (sb, v, low) = scripted(|_| ok(""));
        let mut n = node(&["true"]);
        n.acceptance = vec![
            "`cargo tree; rm -rf x` and `rg foo | sh` and `rm -rf target` and `rg --pre sh x` and `cargo build`".into(),
        ];
        v.verify(&n, &sid()).await.unwrap();
        let seen = sb.seen.lock().unwrap();
        assert_eq!(*seen, vec!["true".to_owned(), DIFF_COMMAND.to_owned()]);
        assert!(
            !low.questions()[0]
                .evidence
                .iter()
                .any(|e| e.contains("from this criterion"))
        );
    }

    #[tokio::test]
    async fn span_equal_to_a_verify_command_is_not_run_twice() {
        let (sb, v, low) = scripted(|c| {
            if c == "cargo test -p aos-core" {
                ok("test result: ok")
            } else {
                ok("")
            }
        });
        let mut n = node(&["cargo test -p aos-core"]);
        n.acceptance = vec!["`cargo test -p aos-core` passes".into()];
        v.verify(&n, &sid()).await.unwrap();
        let seen = sb.seen.lock().unwrap();
        assert_eq!(
            seen.iter()
                .filter(|c| *c == "cargo test -p aos-core")
                .count(),
            1
        );
        assert!(low.questions()[0].evidence.iter().any(|e| e
            == "Command `cargo test -p aos-core` from this criterion is a verify command that passed; output tail:\ntest result: ok"));
    }

    #[tokio::test]
    async fn criterion_commands_respect_item_and_node_caps() {
        let (sb, v, _low) = scripted(|_| ok(""));
        let mut n = node(&["true"]);
        n.acceptance = vec![
            "`rg a` `rg b` `rg c` `rg d`".into(),
            "`rg e` `rg f` `rg g`".into(),
            "`rg h` `rg a`".into(),
        ];
        v.verify(&n, &sid()).await.unwrap();
        let seen = sb.seen.lock().unwrap();
        let run: Vec<&str> = seen
            .iter()
            .filter(|c| c.starts_with("rg "))
            .map(String::as_str)
            .collect();
        assert_eq!(run, vec!["rg a", "rg b", "rg c", "rg e", "rg f", "rg g"]);
    }

    #[tokio::test]
    async fn no_judge_runs_no_criterion_commands() {
        let sb = Arc::new(Scripted {
            seen: std::sync::Mutex::new(Vec::new()),
            respond: |_| ok(""),
        });
        let v = CommandVerifier::new(sb.clone());
        let mut n = node(&["true"]);
        n.acceptance = vec!["`rg foo` finds nothing".into()];
        assert!(v.verify(&n, &sid()).await.unwrap().passed);
        assert_eq!(*sb.seen.lock().unwrap(), vec!["true".to_owned()]);
    }

    #[test]
    fn criterion_commands_extracts_allowlisted_spans() {
        assert_eq!(
            criterion_commands(
                "`cargo tree -p x` and `git log -1` and `gitx` and `cargo` and `rg` and `unclosed"
            ),
            vec!["cargo tree -p x", "git log -1", "rg"]
        );
        assert!(criterion_commands("`grep $(id) f` `git status > f` `rg (a)`").is_empty());
        assert!(criterion_commands("`git diff --output=x` `git diff --ext-diff`").is_empty());
        assert!(criterion_commands("no spans").is_empty());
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
