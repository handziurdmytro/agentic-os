---
id: adr-0017-per-call-shell-risk-classification
type: adr
title: Per-call shell risk classification for unconfined bash
summary: Unconfined bash gets a per-call risk from a conservative quote-aware classifier; ReadOnly and Reversible calls run without approval, unproven calls stay Irreversible. Amends ADR-0014.
tags: [decision, security, sandbox, approval, tools, checkpoint, aos-tools, aos-harness, aos-cli]
related: [adr-0014-irreversible-tool-approval-and-sandbox-policy, adr-0013-event-vocabulary-tool-call-protocol, adr-0002-event-log-source-of-truth, aos-tools, aos-harness, aos-cli, aos-sandbox, invariants]
sources: [crates/aos-tools/src/shell_policy.rs::classify, crates/aos-tools/src/shell_policy.rs::tests::table, crates/aos-tools/src/shell_policy.rs::tests::gitignored_and_git_targets_rejected, crates/aos-tools/src/bash.rs::risk_for, crates/aos-harness/src/agent.rs::execute_started, crates/aos-harness/src/agent.rs::checkpoint, crates/aos-harness/tests/shell.rs::reversible_command_runs_without_approval, crates/aos-harness/tests/shell.rs::bash_call_logs_shell_executed_before_finished, crates/aos-core/src/event.rs::ShellRecord, kb/decisions/ADR-0014-irreversible-tool-approval-and-sandbox-policy.md]
status: draft
confidence: verified
last_verified: 2026-12-07@5d7bf02
decision: proposed
---
# ADR-0017: Per-call shell risk classification for unconfined bash

Date: 2026-12-07 · Decision: proposed (owner not yet asked) · Deciders: aos-librarian drafting from the coordinator's backend work (no card; uncommitted working tree on top of 5d7bf02)

## Context
ADR-0014 makes bash Reversible only under bubblewrap with no network. Every unconfined call
(`--sandbox none` or `--network`) therefore needs human approval, even `ls` or `echo x > file`.
The owner needs approval reserved for genuinely risky commands, and the approval prompt and the UI
need a reason for each call.

## Decision
1. Bash gets a per-call risk through `Tool::risk_for(input, ctx)` (`crates/aos-tools/src/lib.rs`). The
   harness uses it, not `spec().risk`, for the approval decision, for `ApprovalRequest.risk` and
   `reason`, and for the checkpoint rule after a non-ReadOnly call
   (`crates/aos-harness/src/agent.rs::execute_started`). Test: crates/aos-harness/tests/shell.rs::reversible_command_runs_without_approval.
2. Confined bash stays Reversible with reason "sandboxed". Bash's spec risk is unchanged (it follows
   confinement, ADR-0014 decision 1).
3. Unconfined bash is classified by `aos_tools::shell_policy::classify`, a pure, conservative,
   quote-aware parser. Unparsable input, or any feature it cannot prove, is Irreversible with a reason.
   - ReadOnly: a fixed program list (`READ_ONLY` in shell_policy.rs; `git` is not on it) with argument
     guards. Every argument and `<` input of an auto-run command, except the text arguments of
     `echo` and `printf`, must resolve inside the workdir, with no symlink, `.git` component or
     nested repository on the path. Otherwise Irreversible with "path outside the workdir: <arg>".
     The `--allow-cmd` prefix path is not ReadOnly; see decision 4.
   - Reversible: `mkdir`, `touch`, `cp`, `mv`, `rm` with allow-listed options, and `>` / `>>`
     redirects. Every written path must be strictly inside the workdir, free of `.git`, nested
     repositories and symlinks, not `.gitignore` itself and not gitignored. A recursive `rm` walks the
     tree and rejects `.git`, symlinks and gitignored content (`check_tree`, WALK_LIMIT 10 000 entries).
   - Shell features with targets that cannot be known statically are rejected: expansions, command
     substitution, process substitution, globs, brace groups, `eval`, `exec`, `source`, `sudo`,
     subshells and background `&` (lexer and `simple`). Test: crates/aos-tools/src/shell_policy.rs::tests::table.
4. `--allow-cmd` prefixes (`prefix_allowed`) are Reversible. The program name is not checked, but the
   argument, input and redirect path checks still run (`simple`). Test: crates/aos-tools/src/shell_policy.rs::tests::extra_allow_matches_token_prefix.
5. Nothing that is not provably in these sets is auto-run. No model or policy approves an Irreversible
   call; the approver decides as before (ADR-0014 decisions 2–4).
6. Every successful bash run that reaches the sandbox logs `ShellExecuted { call_id, record }` right
   before its `ToolFinished`. The record carries `command`, `cwd`, `exit_code`, `stdout`, `stderr`,
   `duration_ms`, `timed_out`, `risk` and `reason` (`crates/aos-core/src/event.rs::ShellRecord`). Test:
   crates/aos-harness/tests/shell.rs::bash_call_logs_shell_executed_before_finished. A sandbox exec error
   returns an `is_error` result with no `ShellExecuted` (`crates/aos-tools/src/bash.rs::execute`).

## Consequences
- Unconfined runs need approval only for calls the classifier cannot prove safe.
- Approval prompts and the UI show the classifier's reason.
- Confined behaviour is unchanged.
- Why it is safe: a checkpoint follows every non-ReadOnly call that ran, and rollback restores all
  non-ignored workdir files to that snapshot (`crates/aos-harness/src/agent.rs::checkpoint`). The
  classifier admits only writes to non-ignored, non-`.git`, symlink-free workdir paths, which is what a
  checkpoint captures.
- Hazards, not covered by the checkpoint:
  - Effects outside files are not undone: processes left running, time, external caches.
  - `git` is never auto-run: repo or user config (`core.fsmonitor`, `diff.external`, textconv) can run
    programs. The owner may allow specific git commands with `--allow-cmd`, which trusts that config.
  - `rg` is ReadOnly, and its `--pre` option is guarded (`read_only_args`), but `-z` (decompression) is
    not guarded. Inferred: a decompressor can run through `rg -z`.
  - A program can still open paths that are not in its arguments (defaults, `~/.config`). The rule
    covers the command line only.
  - Writes through hard links reach inodes outside the workdir. Paths created earlier in the same
    command line are checked as they exist before execution.
  - `--allow-cmd` programs are trusted to behave; their argument and redirect paths are still checked.
    Under `--sandbox none` they run unconfined.
- `aos run` and `aos resume` attach no checkpointer today. There, Reversible means "workdir-only", not
  "undoable by AOS". Test for the harness side: crates/aos-harness/tests/checkpoints.rs.

## Alternatives considered
- Keep ADR-0014 as written (every unconfined call needs approval): safe but forces a human decision for
  `ls`. Kept as the fallback for anything the classifier does not prove.
- Parse commands with a full shell grammar: wider surface and more ways to be wrong. Rejected; the
  classifier rejects what it cannot prove instead.
- Let the model or a policy approve Irreversible calls: removes the only human check. Rejected, as in ADR-0014.

## Revisit when
- Owner decides a per-tool allow policy (ADR-0014 "Revisit when" item 1) or a second sandbox backend
  arrives: the classifier's trust boundary must be named again.
- A checkpointer is attached to `aos run` and `aos resume`: "workdir-only" then becomes "undoable".
- A hazard above is exploited or observed: move that program or flag to Irreversible.
