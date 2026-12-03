use std::path::PathBuf;
use std::sync::Arc;

use aos_core::BoxFuture;
use aos_sandbox::{ExecRequest, Sandbox};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{Result, Risk, Tool, ToolContext, ToolOutput, ToolSpec};

/// Risk is fixed at construction: `Reversible` iff confined, else `Irreversible` (test: tests/bash.rs::risk_follows_confinement). A sandbox failure is an `is_error` result, never `Err` (test: tests/bash.rs::sandbox_failure_is_tool_error).
pub struct Bash {
    sandbox: Arc<dyn Sandbox>,
    confined: bool,
    default_timeout_secs: u64,
    max_timeout_secs: u64,
}

impl Bash {
    /// Hazard: `confined` must be true only when the sandbox confines filesystem and network; the flag is not checked. Timeout is clamped to `1..=max_timeout_secs` (test: tests/bash.rs::bash_passes_argv_and_clamps_timeout); a `max_timeout_secs` of 0 acts as 1 (unchecked).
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
    }
}

impl Tool for Bash {
    fn spec(&self) -> ToolSpec {
        let mut description = format!(
            "Run a shell command with `bash -c` in the worktree root (the working directory). \
             Default timeout {} s, maximum {} s.",
            self.default_timeout_secs, self.max_timeout_secs
        );
        if !self.confined {
            description
                .push_str(" This sandbox is not confined: every call needs the user's approval.");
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
        }
    }

    fn execute<'a>(
        &'a self,
        ctx: &'a ToolContext,
        input: Value,
    ) -> BoxFuture<'a, Result<ToolOutput>> {
        Box::pin(async move {
            let inp: BashInput = match serde_json::from_value(input) {
                Ok(i) => i,
                Err(e) => return Ok(error(format!("invalid input: {e}"))),
            };
            if inp.command.trim().is_empty() {
                return Ok(error("command must not be empty".to_string()));
            }
            let request = ExecRequest {
                argv: vec!["bash".to_string(), "-c".to_string(), inp.command],
                cwd: PathBuf::from("."),
                timeout_secs: self.clamp(inp.timeout_secs),
            };
            let timeout = request.timeout_secs;
            let out = match self.sandbox.exec(&ctx.sandbox, request).await {
                Ok(o) => o,
                Err(e) => return Ok(error(format!("sandbox error: {e}"))),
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
            })
        })
    }
}
