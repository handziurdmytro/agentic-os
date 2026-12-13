---
id: aos-tools
type: module
title: aos-tools
summary: Model-callable tools with Risk (ReadOnly|Reversible|Irreversible): fs read/edit with staleness check, bash in sandbox, search, git; MCP tools come from aos-mcp. Seam: Tool.
tags: [module, tools]
related: [aos-mcp, adr-0023-mcp-client, adr-0024-capability-enforcement, aos-sandbox, aos-harness, path-canonicalize-dangling-symlink]
sources: [crates/aos-tools/src/lib.rs, crates/aos-tools/src/path.rs, crates/aos-tools/src/tracker.rs, crates/aos-tools/src/toolset.rs, crates/aos-tools/src/schema.rs, crates/aos-tools/src/fs.rs, crates/aos-tools/src/search.rs, crates/aos-tools/tests/fs.rs, crates/aos-tools/tests/search.rs, crates/aos-tools/src/bash.rs, crates/aos-tools/src/shell_policy.rs, crates/aos-tools/tests/bash.rs, crates/aos-tools/Cargo.toml, T-0040, T-0043, T-0044, T-0045]
status: active
confidence: verified
last_verified: 2026-12-13@d4ecd47
---
# aos-tools

Seam: `Tool` (spec, execute) — `crates/aos-tools/src/lib.rs`.

## Depends on
- aos-core — BoxFuture
- aos-sandbox — SandboxId in ToolContext

## Contracts
- `ToolContext { sandbox, root, caps }`: `caps` (`Option<CapabilitySet>`, serde default None) is set by
  aos-harness `with_capabilities` so a tool can re-check its own grant (aos-mcp, ADR-0025). `root` is absolute and canonical. The fs and search tools resolve
  every path they touch inside it (test: tests/fs.rs::paths_outside_root_are_errors,
  tests/search.rs::path_outside_root_is_error). `bash` does not resolve paths, so only the sandbox
  bounds what it touches (unchecked). Doc on `ToolContext` in `lib.rs`.
- `Tool::execute`: a failure caused by the model's input (bad path, stale file, no match) is
  `Ok(ToolOutput { is_error: true, .. })`. `Err` is reserved for infrastructure failure. The harness
  turns both into is_error tool_results and never aborts the run (doc on `Tool::execute`).

## Invariants
- A tool set is fixed for a whole node conversation (cache invariant I8). `ToolSet` has no add or
  remove method; names match `^[a-zA-Z0-9_-]{1,64}$` and are unique; `specs()` keeps insertion
  order. test: crates/aos-tools/src/toolset.rs::tests (duplicate_name_rejected, invalid_name_rejected,
  specs_keep_insertion_order)
- Path confinement: `path::resolve` rejects empty paths and any path that leaves `root` after
  lexical `.`/`..` normalisation or through a symlink. A symlink component must canonicalize to a
  path inside root; dangling links and link chains are rejected. test:
  crates/aos-tools/src/path.rs::tests (symlink_escape_rejected, dotdot_escape_rejected).
  A looping symlink is rejected as OutsideRoot (fail-safe): untested, no test builds a loop (unchecked).
  Known limit: resolve is a snapshot; a symlink created between resolve and open is not caught
  (TOCTOU, documented on `resolve`; the sandbox bounds that race, unchecked).
- Edits fail if the file changed since it was read. `ReadTracker` keeps sha256 digests per path in
  memory for one run; `check` returns `NotRead` or `Changed`. After a resume the tracker is empty, so
  the model must re-read before editing (fail-safe). test: crates/aos-tools/src/tracker.rs::tests
  (unread_is_not_read, changed_is_stale, rerecord_after_write_is_fresh). `write_file` and `edit_file`
  call `check` before writing; a NotRead or Changed result is is_error ("read_file it first" /
  "file changed since it was read; read it again"). test: crates/aos-tools/tests/fs.rs
  (edit_without_read_is_error, edit_after_external_change_is_stale, write_existing_requires_fresh_read).
- `read_file` caps: files over 10 MiB and files with NUL in the first 8 KiB are is_error; lines over
  2000 chars are cut with a marker; a footer names the next offset. Caps bound what enters the log
  and the prompt, not a token budget. test: tests/fs.rs::read_numbers_lines_and_pages.
- `edit_file` requires a fresh read, a non-empty old_string different from new_string, and exactly one
  match unless replace_all. Non-UTF-8 files are refused by edit. test: tests/fs.rs
  (edit_requires_unique_match, replace_all_replaces_every_match, read_then_edit_succeeds).
- Writes never follow a symlink at the final component. `fs::atomic_write` refuses it before and after
  creating a temp file `.<name>.aos-tmp-<pid>-<n>` (create_new, same directory) and renames over the
  target; the original permissions are kept and the temp file is removed on error. test:
  tests/fs.rs::write_refuses_symlink_final_component. Parent directories swapped for symlinks after
  resolve are still followed (see path.rs TOCTOU limit).
  Hazard: the symlink re-check runs again right before the rename. A link created in the window
  between that re-check and the rename is replaced by the rename, not followed, because rename does
  not follow a symlink at the destination. The rename is what protects, not the check (unchecked).
  Source: crates/aos-tools/src/fs.rs::atomic_write.
- Tool schemas are hand-written and checked by `schema::check_strict_schema` against the subset
  aos-llm accepts with `strict: true`: closed objects (`additionalProperties: false`) and keywords
  type, properties, required, description, additionalProperties, items, enum only. test:
  crates/aos-tools/src/schema.rs::tests (accepts_closed_object, rejects_open_object_and_unknown_keyword).
- `search` and `list_files` (ReadOnly, `search.rs`) walk with `ignore::WalkBuilder` (`require_git(false)`,
  so .gitignore and .ignore apply without a git repo; hidden files included; `.git` skipped; no
  symlink following). Files over 10 MiB and files with NUL in the first 8 KiB are skipped. Output is
  sorted by root-relative path (full path, not per-directory order), then truncated to the cap with a
  `[truncated at N matches]` footer. Invalid regex or glob is is_error; no match is not an error. test:
  crates/aos-tools/tests/search.rs (search_respects_gitignore, results_are_capped, invalid_regex_is_error).
- `bash` (`bash.rs`, T-0045) runs `bash -c <command>` through the `Sandbox` seam in cwd `.`. Risk is
  fixed at construction: Reversible iff `confined`, else Irreversible (the harness asks the owner before
  each call). Timeout is clamped to `1..=max`; a max of 0 counts as 1. Output is `exit code: N` or
  `timed out after N s` or `killed by signal`, then `stdout:` and `stderr:` sections when non-empty.
  is_error = timed out or exit code not 0. A sandbox `Err` becomes is_error text, never `Err`. Empty or
  whitespace-only command is is_error. test: crates/aos-tools/tests/bash.rs (risk_follows_confinement,
  nonzero_exit_is_error, sandbox_failure_is_tool_error, bash_runs_in_local_sandbox).
  Cross-crate contract: a caller may pass `confined = true` only for a sandbox that confines filesystem
  and network (ADR-0014 requires bubblewrap with no network); the flag is not checked by the tool.
- Tool failures return is_error tool_result, never an AOS error (check: M2 harness tests).
- `ToolSpec.strict` (M6 part B, serde default true): built-in tools set `true` and must pass `check_strict_schema`; only foreign schemas (MCP) set `false`, and aos-llm then sends no `strict` key (test: crates/aos-llm/src/convert.rs::tests::non_strict_tools_omit_strict). `Tool::capability()` (default None) names the cap an owner grant must hold for the harness to approve the tool without asking; only `McpTool` returns one (test: crates/aos-harness/tests/mcp_grant.rs::granted_mcp_tool_runs_without_the_approver).
- `Risk`: `Reversible` side effects are confined to the sandbox worktree; `Irreversible` ones reach outside (push, publish, network writes). `Risk::Irreversible` calls are never auto-approved and add +1 to the routing rung of a node needing them (unchecked). `Tool::risk_for(ctx, input)` returns risk plus reason for one call and is never lower than what the call can do (unchecked); the spec risk of `Bash` is fixed at construction (test: tests/bash.rs::risk_follows_confinement).
- `Bash::risk_for` (ADR-0017): confined is `Reversible`; otherwise `shell_policy::classify` against `ctx.root`; unparsable input is `Irreversible` (test: crates/aos-harness/tests/shell.rs::reversible_command_runs_without_approval). `classify` is `Reversible` only when every write lands on a non-ignored, non-`.git`, symlink-free path strictly inside the workdir, or the command starts with an `extra_allow` prefix, and every non-`echo`/`printf` argument and input redirect stays inside the workdir; anything unproven is `Irreversible` with a reason (tests: src/shell_policy.rs::tests::table, src/shell_policy.rs::tests::gitignored_and_git_targets_rejected).
- Hazard: commands starting with an `extra_allow` token prefix run unconfined without approval (test: src/shell_policy.rs::tests::extra_allow_matches_token_prefix). Hazard: `Bash::new` `confined` must be true only when the sandbox confines filesystem and network; not checked. Timeout is clamped to `1..=max_timeout_secs` (test: tests/bash.rs::bash_passes_argv_and_clamps_timeout). A sandbox failure is an `is_error` result (test: tests/bash.rs::sandbox_failure_is_tool_error).
- `Tool::write_targets(input, ctx) -> WriteTargets` (M6 part A, ADR-0024): `Exact(paths)` = exactly what the call writes; `Inferred(paths)` = what a parser found, possibly incomplete in meaning; `Unknown`. Paths are root-relative with `/`. Default: `Exact([])` for a ReadOnly spec, else `Unknown` (fail-safe for future tools, MCP included). `write_file`/`edit_file`: the `path::resolve` result relative to root (lexical, so a write through an in-root symlinked directory reports the link path, not the target: gap), `Exact([])` for unparsable input or a path the tool will refuse (test: tests/fs.rs::write_targets_are_the_resolved_root_relative_path). `bash`: `Inferred(shell_policy::write_targets)` whatever `confined` is, `Unknown` when the policy cannot prove the command or it matches an `extra_allow` prefix (test: tests/bash.rs::write_targets_come_from_the_shell_policy_or_are_unknown).
- `shell_policy::write_targets(command, workdir, extra_allow)`: `None` unless `classify` would be ReadOnly or Reversible without an `extra_allow` match; then every `>`/`>>` target, `mkdir`/`touch`/`rm` operand, `mv` source and destination, `cp` destination (a destination directory contributes `<dir>/<source name>`, not itself). Every possible cwd of a `cd` chain contributes (`cd sub && rm -f old` gives `old` and `sub/old`). `classify` and `write_targets` share one `analyze` (test: src/shell_policy.rs::tests::write_targets_list_every_written_path, src/shell_policy.rs::tests::table).
- `ToolOutput.shell` (the `ShellRecord`) is set only by shell tools; the harness logs it as `ShellExecuted` (test: crates/aos-harness/tests/shell.rs::bash_call_logs_shell_executed_before_finished).
- `read_file` records the file digest for the staleness check (test: tests/fs.rs::edit_after_external_change_is_stale); `search` output is sorted by root-relative path and honours `.gitignore` without a git repo (tests: tests/search.rs::search_finds_matches_sorted, tests/search.rs::search_respects_gitignore); `list_files` sorted and globbed (test: tests/search.rs::list_files_sorted_and_globbed); `ToolSet::specs` and `names` keep insertion order (test: src/toolset.rs::tests::specs_keep_insertion_order); all built-in schemas pass `check_strict_schema` (tests: tests/fs.rs::schemas_are_strict, tests/search.rs::schemas_are_strict).

## Status
M0: trait + types. T-0040 (M2): ToolContext root, path confinement, ReadTracker, ToolSet, strict
schema check. T-0043 (M2): ReadFile (ReadOnly), WriteFile and EditFile (Reversible) in `fs.rs`, 11
tests in tests/fs.rs. T-0044 (M2): Search (`search`) and ListFiles (`list_files`) in `search.rs`
(ReadOnly), 8 tests in tests/search.rs. T-0045 (M2): `Bash` (`bash`) in `bash.rs`, 5 tests in
tests/bash.rs; not yet wired into a ToolSet. Its confinement input is the bwrap sandbox of T-0047 (aos-sandbox module card).
M6 part B (2026-12-14): MCP tools are `aos_mcp::McpTool` in crate aos-mcp (own client, ADR-0023, not rmcp).

## Decisions (cheap to reverse)
- 2026-11-30 (T-0040): `Error` gains `InvalidInput`, `Io { op, kind }`, `Sandbox(#[from])`,
  `DuplicateTool`, `InvalidToolName`; the M0 `Unimplemented` variant is removed.
- 2026-11-30 (T-0040): `path::resolve` returns the lexically normalised path, not the canonical one;
  confinement is checked by walking components with `symlink_metadata`. Any other stat error than
  NotFound is `OutsideRoot` (fail-safe).
- 2026-11-30 (T-0043): file writes go through a temp file plus rename, not an in-place write, so a
  symlink at the target is replaced rather than followed. Blocking fs I/O runs in `spawn_blocking`; a
  JoinError is `Error::Io`, not is_error.
- 2026-11-30 (T-0044): search collects all candidate files, sorts them by root-relative path, and only
  then applies the cap. WalkBuilder's per-directory name order would make the truncated set differ
  from a full path sort. Glob uses globset defaults, so `*` crosses `/`.
- 2026-11-30 (T-0045): invalid bash input (serde failure) is is_error, not `Err`, matching the Tool
  contract. Exit code None without a timeout renders as "killed by signal".
