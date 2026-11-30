---
id: aos-sandbox
type: module
title: aos-sandbox
summary: Disposable per-attempt environments: LocalSandbox (in-place, timeout, output caps, env allowlist) now; bubblewrap T-0047; worktrees M3. Seam: Sandbox.
tags: [module, sandbox]
related: [invariants, negative-rg-check-matches-required-attribute, aos-tools]
sources: [crates/aos-sandbox/src/lib.rs, crates/aos-sandbox/src/local.rs, crates/aos-sandbox/tests/local.rs, crates/aos-sandbox/Cargo.toml, crates/aos-tools/tests/bash.rs, T-0041, T-0045]
status: active
confidence: verified
last_verified: 2026-11-30@d4e8402
---
# aos-sandbox

Seam: `Sandbox` (create, exec, destroy) — `crates/aos-sandbox/src/lib.rs`.
Implementation: `LocalSandbox` — `crates/aos-sandbox/src/local.rs` (T-0041).

## Depends on
- aos-core — BoxFuture
- nix (killpg), tokio (process, timeout)

## Invariants
- No secrets enter a sandbox: the child env is cleared and rebuilt from four names only (PATH, HOME, LANG, TERM); test: crates/aos-sandbox/tests/local.rs::exec_env_is_allowlisted
- A timeout kills the whole process group, including background children; test: tests/local.rs::exec_timeout_kills_process_group
- Captured stdout and stderr are each capped at 64 KiB with a `[truncated N bytes]` marker; test: tests/local.rs::exec_output_is_capped
- Command cwd resolves inside the sandbox root; lexical `..` escape or an outside absolute path is InvalidRequest; test: tests/local.rs::cwd_outside_root_rejected
- destroy is idempotent and never deletes files in in-place mode; later exec is NotFound; test: tests/local.rs::destroy_is_idempotent_and_keeps_dir
- Sandbox death surfaces as a tool error, not a crash. Tool side verified with a fake sandbox returning Err: test: crates/aos-tools/tests/bash.rs::sandbox_failure_is_tool_error. A real destroyed LocalSandbox end to end through the tool is not yet tested.
- Unsafe code is forbidden: `#![forbid(unsafe_code)]` stays in lib.rs; kill goes through nix's safe wrapper (check: review)

## Status
- M0: trait + spec/exec types.
- M2 T-0041 (2026-11-30): LocalSandbox, in-place only. `base_rev: Some(_)` and `Confinement::Bubblewrap` return Unsupported.
- M2 T-0047: fills `bwrap.rs` (currently a `//!` stub) behind `Confinement::Bubblewrap`. Public shapes are final for M2.
- Git worktrees and memory limits: M3 (T-0041 why).

## Decisions (cheap to reverse)
- 2026-11-29: crate-local `Error` is `#[non_exhaustive]`. The M0 `Unimplemented` variant was replaced on 2026-11-30 by Unsupported, NotFound, InvalidRequest, Spawn and Unavailable.
- 2026-11-30: timed-out capture buffers are shared behind a mutex, so partial output survives when a background child holds the pipe past the 2 s drain grace (readers are then aborted). Mutex poisoning is recovered, not unwrapped.
- 2026-11-30: path confinement is lexical only; symlinks inside the root are not resolved (per T-0041 card scope). Compare path-canonicalize-dangling-symlink for the tool-side check.
- 2026-11-30: `std::fs::canonicalize` is used in `create` because the workspace tokio lacks the `fs` feature and Cargo.toml was out of scope.

## Known gaps
- Normal exit with a background child that keeps the pipes open costs the 2 s drain grace and leaves the child running. Idea: killpg after leader exit (T-0041 follow-up, not scheduled).
- The timeout test treats a zombie (state Z in /proc) as gone; a killed process can linger as a zombie while /proc is present.
