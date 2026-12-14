---
id: aos-sandbox
type: module
title: aos-sandbox
summary: Disposable per-attempt environments: LocalSandbox (in place or a detached git worktree, timeout, output caps, env allowlist) and bubblewrap confinement (fails closed, never unconfined). Seam: Sandbox.
tags: [module, sandbox, security]
related: [adr-0031-self-hosting-card-runner, adr-0026-parallel-nodes-in-worktrees, aos-kernel, invariants, negative-rg-check-matches-required-attribute, aos-tools, adr-0014-irreversible-tool-approval-and-sandbox-policy, bwrap-merged-usr-loader-missing]
sources: [crates/aos-sandbox/src/local.rs::remove_worktree, crates/aos-sandbox/src/lib.rs, crates/aos-sandbox/src/local.rs, crates/aos-sandbox/src/bwrap.rs, crates/aos-sandbox/src/checkpoint.rs, crates/aos-sandbox/tests/local.rs, crates/aos-sandbox/tests/bwrap.rs, crates/aos-sandbox/Cargo.toml, crates/aos-tools/tests/bash.rs, T-0041, T-0045, T-0047]
status: active
confidence: verified
last_verified: 2026-12-15@b07aadc
---
# aos-sandbox

Seam: `Sandbox` (create, exec, destroy) — `crates/aos-sandbox/src/lib.rs`.
Implementations: `LocalSandbox` — `crates/aos-sandbox/src/local.rs` (T-0041, in-place). Bubblewrap
profile and probe — `crates/aos-sandbox/src/bwrap.rs` (T-0047), used for `Confinement::Bubblewrap`.

## Depends on
- aos-core — BoxFuture
- nix (killpg), tokio (process, timeout)

## Invariants
- No secrets enter a sandbox: the child env is cleared and rebuilt from four names only (PATH, HOME, LANG, TERM), plus CARGO_HOME (and CARGO_NET_OFFLINE under bwrap without network) only when `with_cargo_home` is set, plus the `with_env` passthrough; test: crates/aos-sandbox/tests/local.rs::exec_env_is_allowlisted
- Env passthrough (2026-12-14, ADR-0031): `LocalSandbox::with_env(Vec<(name, value)>) -> Result<Self>` checks each pair with `check_env`: name `[A-Za-z_][A-Za-z0-9_]*`, not secret-like (`is_secret_env_name`: upper-cased name contains KEY, TOKEN, SECRET or PASSWORD, or starts with ANTHROPIC_, JEV_, AOS_GATEWAY_), not one the sandbox sets (PATH, HOME, LANG, TERM, PWD, CARGO_HOME, CARGO_NET_OFFLINE), no NUL in the value; else `InvalidRequest`. `create` copies the list into the entry; unconfined children get it after the base env, bwrap gets `--setenv` pairs after `--clearenv` and the cargo vars (test: tests/local.rs::exec_env_passthrough_reaches_the_child, tests/local.rs::env_passthrough_refuses_secret_reserved_and_malformed_names, unit bwrap::tests::argv_sets_passthrough_env_after_clearenv). A later `with_env` affects later `create` calls only (unchecked).
- A timeout kills the whole process group, including background children; test: tests/local.rs::exec_timeout_kills_process_group
- Captured stdout is capped at 64 KiB with a `[truncated N bytes]` marker; test: tests/local.rs::exec_output_is_capped. Stderr is capped the same way in `local.rs` (the capture path), but no test checks the stderr cap (unchecked).
- Command cwd resolves inside the sandbox root; lexical `..` escape or an outside absolute path is InvalidRequest; test: tests/local.rs::cwd_outside_root_rejected
- destroy is idempotent and never deletes files in in-place mode; later exec is NotFound; test: tests/local.rs::destroy_is_idempotent_and_keeps_dir
- Worktree mode (2026-12-14, ADR-0026): `SandboxSpec.base_rev: Some(<40 or 64 lowercase hex>)` needs `SandboxSpec.worktree: Some(<absolute path>)` (`#[serde(default)]`); `create` makes the parent, refuses a path inside the repo or containing it, replaces a leftover dir at the path, runs `git worktree add --detach <path> <rev>` and uses the canonical worktree as the root; destroy runs `remove_worktree` (`git worktree remove --force`, then remove the dir, then `git worktree prune`), a second destroy is Ok. Git runs with `core.hooksPath=/dev/null`, `core.fsmonitor=false` and without inherited `GIT_DIR`/`GIT_WORK_TREE`/`GIT_INDEX_FILE`/`GIT_COMMON_DIR`. (test: tests/local.rs::worktree_needs_a_full_commit_id_and_a_path_outside_the_repo, tests/local.rs::worktree_sandbox_runs_at_the_commit_and_destroy_is_idempotent, tests/local.rs::worktree_create_replaces_a_leftover_dir)
- Worktree under bubblewrap: the root bound read-write is the worktree, and `<repo>/.git` (when a directory) is added read-only so git can read objects; a failed bind check or probe removes the new worktree before returning the error (unchecked: no bwrap test with an AOS-created worktree).
- Linked worktree root (2026-12-15): under bwrap, when the root's `.git` is a file (a linked worktree, AOS-created or given as `repo`, e.g. an eval's own `git worktree add`), `linked_git_dirs` parses `gitdir:` (relative to the root) and its `commondir`, canonicalizes both, and adds the common git dir (and the gitdir if outside it) to the read-only binds unless already inside the root or already listed. Unresolvable paths add nothing. Without it every git command in the sandbox failed with `gitfile does not point to a valid repository`. (test: src/local.rs::tests::linked_worktree_resolves_the_common_git_dir, src/local.rs::tests::gitdir_inside_the_root_or_unresolvable_adds_nothing, tests/bwrap.rs::bwrap_git_works_in_an_external_linked_worktree)
- Sandbox death surfaces as a tool error, not a crash. Tool side verified with a fake sandbox returning Err: test: crates/aos-tools/tests/bash.rs::sandbox_failure_is_tool_error. A real destroyed LocalSandbox end to end through the tool is not yet tested.
- Bubblewrap never falls back to unconfined: a failed probe (missing program, non-zero exit, 5 s timeout) makes `create` return `Error::Unavailable`; test: tests/bwrap.rs::missing_bwrap_is_unavailable_not_fallback. Policy: ADR-0014 point 6 (proposed).
- Under bwrap only the sandbox root is bound read-write; `/usr`, `/etc`, `/bin`, `/sbin`, `/lib`, `/lib64` (when present) and extra paths are read-only; test: unit bwrap::tests::argv_binds_root_rw_and_system_ro. Writes outside the root fail; test: tests/bwrap.rs::bwrap_cannot_write_outside_root. Writes inside persist; test: tests/bwrap.rs::bwrap_writes_inside_root_persist.
- Neither `/` nor the user's home is bound: `bwrap_argv` drops an extra `/`, and `create` rejects `/`, the home (from `$HOME`) and its ancestors as bind sources with InvalidRequest. Tests: unit bwrap::tests::argv_never_binds_home_or_slash, tests/bwrap.rs::bwrap_rejects_binding_slash_or_home.
- The home is not visible inside the sandbox; test: tests/bwrap.rs::bwrap_cannot_see_home.
- Network off means an empty network namespace: a connect to a host listener fails there and succeeds with `network: true` (control); test: tests/bwrap.rs::bwrap_has_no_network. Argv: unit bwrap::tests::argv_unshares_net_unless_network.
- Bubblewrap env is exactly PATH, HOME (= the root), LANG, TERM, plus PWD that bwrap's `--chdir` sets; nothing from the host. With a cargo home configured it adds CARGO_HOME=/tmp/cargo-home, and CARGO_NET_OFFLINE=true when network is off (unit bwrap::tests::argv_cargo_offline_only_without_network, bwrap::tests::argv_without_cargo_home_adds_nothing). Test: tests/bwrap.rs::bwrap_env_is_allowlisted_and_home_is_root.
- With a cargo home configured, only `<cargo_home>/registry` and `<cargo_home>/git` are bound read-only (`--ro-bind-try`) at `/tmp/cargo-home/{registry,git}` after the `/tmp` tmpfs; the cargo home itself is never a bind source, so `credentials.toml` stays invisible. Tests: unit bwrap::tests::argv_binds_cargo_registry_and_git_ro_under_tmp, bwrap::tests::argv_never_binds_cargo_home_itself, tests/bwrap.rs::bwrap_cargo_registry_is_visible_read_only.
- Unconfined with a cargo home configured: the child env gets CARGO_HOME=<host cargo home>, no offline flag; test: tests/local.rs::exec_env_gets_cargo_home_when_configured.
- The cargo home is validated in `create` like extra paths: absolute, canonical, UTF-8, not `/` or the user's home or its ancestors (InvalidRequest); a missing directory means no cargo home (unchecked).
- Facts from former doc comments: `CHILD_PATH` is `/usr/local/bin:/usr/bin:/bin` and also resolves the bwrap program; system dirs are bound with `--ro-bind-try` and merged-usr symlinks resolve through the bind; the probe waits at most 5 s and carries at most 512 bytes of stderr into `Unavailable` (unchecked); `bwrap_argv` is pure, callers pass absolute UTF-8 paths and a cwd inside the root, and an extra path equal to `/` is dropped (unchecked); output caps are 64 KiB per stream and the pipe drain grace after exit is 2 s; `LocalSandbox::with_bwrap_program` and `with_cargo_home` affect later `create` calls only (unchecked); `resolve_cwd` is lexical and rejects escapes (test: tests/local.rs::cwd_outside_root_rejected); `check_bind` rejects `/`, non-UTF-8 and the home or its ancestors (test: tests/bwrap.rs::bwrap_rejects_binding_slash_or_home); a bwrap sandbox is never unconfined (test: tests/bwrap.rs::missing_bwrap_is_unavailable_not_fallback).
- Under bwrap a timeout kills inner processes too: `--die-with-parent` and the pid namespace take them down, and `--new-session` keeps the group kill on bwrap's own group. Test: tests/bwrap.rs::bwrap_timeout_kills_inner_processes.
- Unsafe code is forbidden: `#![forbid(unsafe_code)]` stays in lib.rs; kill goes through nix's safe wrapper (check: review)
- `Error::Git`: `code` is `None` when a signal ended git; `stderr` is lossy UTF-8 capped at 4 KiB (unchecked).
- `ShadowCheckpointer` (`crates/aos-sandbox/src/checkpoint.rs`): one shadow repo per canonical work tree (`--object-format=sha1`); refuses `state_dir` equal to or inside the work tree with `InvalidRequest` (test: tests/checkpoint.rs::state_dir_inside_workdir_refused). Git runs with cleared env and an empty hooks dir (test: tests/checkpoint.rs::hooks_never_run). Snapshots skip ignored files, `.git` and nested repos (test: tests/checkpoint.rs::gitignored_files_untouched, tests/checkpoint.rs::nested_git_repo_untouched, tests/checkpoint.rs::workdir_git_dir_untouched). Commit ids are checked as 40 or 64 lowercase hex before any git call (test: tests/checkpoint.rs::rejects_non_hex_commit).
- `ShadowCheckpointer::restore` / `plan`: `plan` equals `restore`'s `changes` for an unchanged workdir (test: tests/checkpoint.rs::plan_matches_restore); `added`/`removed` count lines (`None` for binary files and conflicts). Order: undo commit under `refs/aos/undo/<unix_ms>` (restoring `undo` returns pre-restore state, test: tests/checkpoint.rs::undo_returns_pre_restore_state), writes, deletes (only paths in head snapshot and not in target, test: tests/checkpoint.rs::unseen_file_survives_restore), then head moves to `target`.
- Checkpointer hazards: calls are serialized per instance only (two instances on one workdir share the shadow index, unchecked); never writes or deletes through a symlink, `.git`, or nested repo (`Conflict`, test: tests/checkpoint.rs::symlink_not_followed, tests/checkpoint.rs::nested_git_repo_untouched, src/checkpoint.rs::tests::path_safe_clauses), though a parent swapped for a symlink between check and rename is followed (unchecked).

## Status
- M0: trait + spec/exec types.
- M2 T-0041 (2026-11-30): LocalSandbox, in-place only. M7 part A (2026-12-14): `base_rev` creates a git worktree (above); `Unsupported` is no longer returned by `create`.
- M2 T-0047 (2026-11-30): `Confinement::Bubblewrap` implemented: `bwrap_argv` wraps every command, `probe` runs in `create`, `LocalSandbox::with_bwrap_program` sets the program (default `bwrap`). Public shapes are final for M2.
- M2 T-0052 (2026-12-01): aos-cli defaults to `Confinement::Bubblewrap` and passes `extra_ro_paths` and network from the flags; no change in this crate. The sandbox choice is not logged, so resume can change confinement (aos-cli Known gaps).
- M2 (2026-12-08): `LocalSandbox::with_cargo_home(Option<PathBuf>)` (default None) gives cargo an offline registry under bwrap and CARGO_HOME unconfined.
- Landlock, memory limits: later (T-0047 why).

## Decisions (cheap to reverse)
- 2026-11-29: crate-local `Error` is `#[non_exhaustive]`. The M0 `Unimplemented` variant was replaced on 2026-11-30 by Unsupported, NotFound, InvalidRequest, Spawn and Unavailable.
- 2026-11-30: timed-out capture buffers are shared behind a mutex, so partial output survives when a background child holds the pipe past the 2 s drain grace (readers are then aborted). Mutex poisoning is recovered, not unwrapped.
- 2026-11-30: path confinement is lexical only; symlinks inside the root are not resolved (per T-0041 card scope). Compare path-canonicalize-dangling-symlink for the tool-side check.
- 2026-11-30: `std::fs::canonicalize` is used in `create` because the workspace tokio lacks the `fs` feature and Cargo.toml was out of scope.
- 2026-11-30 (T-0047): `probe` is async with a 5 s `tokio::time::timeout` and `kill_on_drop`, because it runs inside async `create`; a blocking wait would stall a runtime worker. The card said sync.
- 2026-11-30 (T-0047): the probe also binds `/etc /bin /sbin /lib /lib64` read-only when present. The card's literal `/usr`-only probe fails on merged-usr hosts (gotcha bwrap-merged-usr-loader-missing). The probe is a superset of the card's command.
- 2026-11-30 (T-0047): probe and bwrap run with `env_clear` and PATH=`CHILD_PATH` (`/usr/local/bin:/usr/bin:/bin`), so no parent env reaches bwrap.
- 2026-11-30 (T-0047): the home is taken from `$HOME` (canonicalized). passwd lookup (getpwuid) is not used; the `nix` user feature is not enabled.
- 2026-11-30 (T-0047): bind paths become argv strings with `to_string_lossy`, safe because `create` rejects non-UTF-8 roots and extra paths.

- 2026-12-08: CARGO_HOME is `/tmp/cargo-home` on the tmpfs, so cargo writes nothing into the workdir except target/ and Cargo.lock; registry and git are mounted read-only, so crates missing from the host cache cannot be fetched offline.

## Known gaps
- Normal exit with a background child that keeps the pipes open costs the 2 s drain grace and leaves the child running. Idea: killpg after leader exit (T-0041 follow-up, not scheduled).
- The timeout test treats a zombie (state Z in /proc) as gone; a killed process can linger as a zombie while /proc is present.
- `$HOME` is trusted as the user's home; a HOME that differs from the passwd entry is not detected.
- The sandbox config (confinement, network, extra paths) is not recorded in the event log, so a resume can change confinement (ADR-0014 Consequences).
- `SandboxSpec::max_memory_bytes` is ignored by every implementation: `LocalSandbox` (bubblewrap runs inside it) never reads the field, and no test sets a value other than `None`. Verified 2026-12-04 by rg over crates/ (only the field definition in `src/lib.rs` and `None` literals). Implement or remove the field; sources: crates/aos-sandbox/src/lib.rs::SandboxSpec.
