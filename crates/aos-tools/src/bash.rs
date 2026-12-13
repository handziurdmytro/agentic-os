use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use aos_core::{BoxFuture, ShellRecord};
use aos_sandbox::{ExecRequest, Sandbox};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{Result, Risk, Tool, ToolContext, ToolOutput, ToolSpec, WriteTargets};

pub struct Bash {
    sandbox: Arc<dyn Sandbox>,
    confined: bool,
    default_timeout_secs: u64,
    max_timeout_secs: u64,
    allow: Vec<String>,
}

impl Bash {
    pub fn with_allow(mut self, prefixes: Vec<String>) -> Self {
        self.allow = prefixes;
        self
    }

    pub fn new(
        sandbox: Arc<dyn Sandbox>,
        confined: bool,
        default_timeout_secs: u64,
        max_timeout_secs: u64,
    ) -> Self {
        Self {
            sandbox,
            confined,
            default_timeout_secs,
            max_timeout_secs,
            allow: Vec::new(),
        }
    }

    fn clamp(&self, requested: Option<u64>) -> u64 {
        requested
            .unwrap_or(self.default_timeout_secs)
            .clamp(1, self.max_timeout_secs.max(1))
    }
}

#[derive(Deserialize)]
struct BashInput {
    command: String,
    timeout_secs: Option<u64>,
}

fn error(content: String) -> ToolOutput {
    ToolOutput {
        content,
        is_error: true,
        shell: None,
    }
}

fn risk_name(risk: Risk) -> String {
    serde_json::to_value(risk)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

impl Tool for Bash {
    fn spec(&self) -> ToolSpec {
        let mut description = format!(
            "Run a shell command with `bash -c` in the worktree root (the working directory). \
             Default timeout {} s, maximum {} s.",
            self.default_timeout_secs, self.max_timeout_secs
        );
        if !self.confined {
            description.push_str(
                " This sandbox is not confined: a call needs the user's approval unless it only \
                 reads, or writes plain paths inside the working directory with \
                 mkdir/touch/cp/mv/rm or a `>` redirect.",
            );
        }
        ToolSpec {
            name: "bash".to_string(),
            description,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "command": {
                        "type": "string",
                        "description": "The shell command to run."
                    },
                    "timeout_secs": {
                        "type": "integer",
                        "description": "Timeout in seconds; clamped to the maximum."
                    }
                },
                "required": ["command"],
                "additionalProperties": false
            }),
            risk: if self.confined {
                Risk::Reversible
            } else {
                Risk::Irreversible
            },
            strict: true,
        }
    }

    fn risk_for(&self, input: &Value, ctx: &ToolContext) -> (Risk, String) {
        if self.confined {
            return (Risk::Reversible, crate::SANDBOXED_REASON.to_owned());
        }
        match input.get("command").and_then(Value::as_str) {
            Some(command) => crate::shell_policy::classify(command, &ctx.root, &self.allow),
            None => (Risk::Irreversible, "invalid input".to_owned()),
        }
    }

    fn write_targets(&self, input: &Value, ctx: &ToolContext) -> WriteTargets {
        input
            .get("command")
            .and_then(Value::as_str)
            .and_then(|command| crate::shell_policy::write_targets(command, &ctx.root, &self.allow))
            .map_or(WriteTargets::Unknown, WriteTargets::Inferred)
    }

    fn execute<'a>(
        &'a self,
        ctx: &'a ToolContext,
        input: Value,
    ) -> BoxFuture<'a, Result<ToolOutput>> {
        Box::pin(async move {
            let (risk, reason) = self.risk_for(&input, ctx);
            let inp: BashInput = match serde_json::from_value(input) {
                Ok(i) => i,
                Err(e) => return Ok(error(format!("invalid input: {e}"))),
            };
            if inp.command.trim().is_empty() {
                return Ok(error("command must not be empty".to_string()));
            }
            let request = ExecRequest {
                argv: vec!["bash".to_string(), "-c".to_string(), inp.command.clone()],
                cwd: PathBuf::from("."),
                timeout_secs: self.clamp(inp.timeout_secs),
            };
            let timeout = request.timeout_secs;
            let started = Instant::now();
            let result = self.sandbox.exec(&ctx.sandbox, request).await;
            let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            let out = match result {
                Ok(o) => o,
                Err(e) => return Ok(error(format!("sandbox error: {e}"))),
            };
            let shell = ShellRecord {
                command: inp.command,
                cwd: ".".to_owned(),
                exit_code: out.exit_code,
                stdout: out.stdout.clone(),
                stderr: out.stderr.clone(),
                duration_ms,
                timed_out: out.timed_out,
                risk: risk_name(risk),
                reason,
            };
            let mut content = if out.timed_out {
                format!("timed out after {timeout} s")
            } else {
                match out.exit_code {
                    Some(n) => format!("exit code: {n}"),
                    None => "killed by signal".to_string(),
                }
            };
            if !out.stdout.is_empty() {
                content.push_str("\nstdout:\n");
                content.push_str(&out.stdout);
            }
            if !out.stderr.is_empty() {
                content.push_str("\nstderr:\n");
                content.push_str(&out.stderr);
            }
            Ok(ToolOutput {
                content,
                is_error: out.timed_out || out.exit_code != Some(0),
                shell: Some(shell),
            })
        })
    }
}
