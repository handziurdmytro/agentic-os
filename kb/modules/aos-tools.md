---
id: aos-tools
type: module
title: aos-tools
summary: Model-callable tools with Risk (ReadOnly|Reversible|Irreversible): fs read/edit with staleness check, bash in sandbox, search, git; MCP via rmcp. Seam: Tool.
tags: [module, tools]
related: [aos-sandbox, aos-harness, path-canonicalize-dangling-symlink]
sources: [crates/aos-tools/src/lib.rs, crates/aos-tools/src/path.rs, crates/aos-tools/src/tracker.rs, crates/aos-tools/src/toolset.rs, crates/aos-tools/src/schema.rs, crates/aos-tools/Cargo.toml, T-0040]
status: active
confidence: verified
last_verified: 2026-11-30@b682371
---
# aos-tools

Seam: `Tool` (spec, execute) — `crates/aos-tools/src/lib.rs`.

## Depends on
- aos-core — BoxFuture
- aos-sandbox — SandboxId in ToolContext

## Contracts
- `ToolContext { sandbox, root }`: `root` is absolute and canonical; every path a tool touches must
  resolve inside it (doc on `ToolContext` in `lib.rs`).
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
  path inside root; dangling or looping symlinks are rejected. test:
  crates/aos-tools/src/path.rs::tests (symlink_escape_rejected, dotdot_escape_rejected).
  Known limit: resolve is a snapshot; a symlink created between resolve and open is not caught
  (TOCTOU, documented on `resolve`).
- Edits fail if the file changed since it was read. `ReadTracker` keeps sha256 digests per path in
  memory for one run; `check` returns `NotRead` or `Changed`. After a resume the tracker is empty, so
  the model must re-read before editing (fail-safe). test: crates/aos-tools/src/tracker.rs::tests
  (unread_is_not_read, changed_is_stale, rerecord_after_write_is_fresh). The file tools that call it
  land in T-0043.
- Tool schemas are hand-written and checked by `schema::check_strict_schema` against the subset
  aos-llm accepts with `strict: true`: closed objects (`additionalProperties: false`) and keywords
  type, properties, required, description, additionalProperties, items, enum only. test:
  crates/aos-tools/src/schema.rs::tests (accepts_closed_object, rejects_open_object_and_unknown_keyword).
- Tool failures return is_error tool_result, never an AOS error (check: M2 harness tests).

## Status
M0: trait + types. T-0040 (M2): ToolContext root, path confinement, ReadTracker, ToolSet, strict
schema check. `fs.rs`, `search.rs`, `bash.rs` are stubs until T-0043, T-0044, T-0045.
M6: MCP client (rmcp, stateless spec 2026-07-28).

## Decisions (cheap to reverse)
- 2026-11-30 (T-0040): `Error` gains `InvalidInput`, `Io { op, kind }`, `Sandbox(#[from])`,
  `DuplicateTool`, `InvalidToolName`; the M0 `Unimplemented` variant is removed.
- 2026-11-30 (T-0040): `path::resolve` returns the lexically normalised path, not the canonical one;
  confinement is checked by walking components with `symlink_metadata`. Any other stat error than
  NotFound is `OutsideRoot` (fail-safe).
