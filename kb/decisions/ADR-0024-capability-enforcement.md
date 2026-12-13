---
id: adr-0024-capability-enforcement
type: adr
title: Node write scopes enforced at the tool gate
summary: Solve attempts get Write caps from scope.write; out-of-scope file writes are denied, unconfined bash asks, confined bash runs and a post-attempt git check reverts and fails; empty scope is open.
tags: [decision, capabilities, security, aos-core, aos-harness, aos-kernel, aos-planner, aos-tools, aos-cli]
related: [aos-mcp, adr-0023-mcp-client, aos-core, aos-tools, aos-harness, aos-kernel, aos-planner, aos-cli, aos-ui, adr-0014-irreversible-tool-approval-and-sandbox-policy, adr-0017-per-call-shell-risk-classification, adr-0013-event-vocabulary-tool-call-protocol, adr-0018-jev-first-for-typed-judgments]
sources: [crates/aos-core/src/capability.rs::CapabilitySet, crates/aos-core/src/event.rs::EventKind, crates/aos-tools/src/lib.rs::WriteTargets, crates/aos-tools/src/shell_policy.rs::write_targets, crates/aos-harness/src/agent.rs::scope_check, crates/aos-kernel/src/lib.rs::SolveOpts, crates/aos-planner/src/lib.rs::plan_schema, crates/aos-cli/src/solve.rs::granted, crates/aos-harness/tests/capabilities.rs, crates/aos-kernel/tests/solve.rs::a_write_outside_the_node_scope_is_denied_in_its_attempt, crates/aos-kernel/src/scope_guard.rs, crates/aos-kernel/tests/solve.rs::sandboxed_writes_outside_the_scope_are_reverted_and_fail_the_attempt]
status: active
confidence: verified
last_verified: 2026-12-13@d4ecd47
decision: proposed
---
# ADR-0024: Node write scopes enforced at the tool gate

Date: 2026-12-13 · Decision: proposed, awaiting the owner · Deciders: owner, M6 part A

## Context
`aos_core::Capability` existed since M0 but nothing used it, and `TaskNode.scope.write` was always
empty: in `aos solve` an attempt could write anywhere in the workdir, so one node could silently
change files that belong to another node or to nobody. M6 adds MCP tools and network grants, which
need the same default-deny gate. ADR-0023 is reserved for the MCP client.

## Decision
1. The planner asks for 0 to 8 repository-relative `write` globs per node (schema key required,
   empty list allowed); an invalid glob or more than 8 is a plan validation error (retry once).
2. The kernel builds each attempt's caps with `CapabilitySet::for_node(node, &SolveOpts.granted)`:
   one `Write` per glob plus the owner-granted `Mcp`, `Network`, `Exec` caps; granted `Read`/`Write`
   are dropped. `AgentLoop::with_capabilities` applies them; without it nothing changes, so
   `aos run` and the single-session API keep today's behaviour.
3. Before guard and approval, for a call whose per-call risk is not ReadOnly and only when the set
   has a `Write` cap, the harness asks `Tool::write_targets`:
   - `Exact` (write_file, edit_file) with a path outside every glob: not run, not asked; logged as
     `capability_denied {call_id, tool, reason}` and returned as an is_error tool result.
   - `Inferred` (bash, from the ADR-0017 classifier) outside, or `Unknown`: unconfined bash gets
     its risk raised to Irreversible with the scope reason, so it goes to the approver (ADR-0014).
     Confined bash (risk reason `SANDBOXED_REASON`, bubblewrap without network) runs as before
     (amended 2026-12-13, owner).
4. Post-attempt check in the kernel (amended 2026-12-13, owner), the enforcement for confined bash
   and anything else that writes behind the harness's back: right before an attempt of a node that
   restricts writes, the kernel snapshots `git status --porcelain -z --untracked-files=all` plus a
   sha256 (and the bytes) of every path dirty at that moment. Right after the agent ends, before the
   Rust gate's `cargo fmt` and verify, it compares: a path dirty only now, or a dirty path whose
   content changed, counts as written by the attempt. Each such path outside the scope is reverted
   (dirty-at-snapshot paths to their snapshot bytes, clean tracked paths with
   `git checkout HEAD --`, new paths removed and unstaged, empty new directories pruned); the
   attempt fails with `the attempt wrote outside this node's write scope: <paths>; allowed:
   <globs>; those changes were reverted`, verify is skipped, and the request session logs
   `capability_denied {call_id: "attempt", tool: "scope_check", reason}`. The check runs before
   `cargo fmt` because the formatter rewrites files the agent never touched and would otherwise be
   blamed for them. A workdir that is not a git repository is not checked (one tracing line).
5. A node with an empty write scope stays unrestricted inside the workdir (known gap, kept so
   old plans and planners that leave the list empty behave as before).
6. `aos solve --allow-mcp SERVER/TOOL` / `--allow-net HOST` and `allow_mcp`/`allow_net` in the API
   fill `granted`. They are carried to every attempt. Amended 2026-12-14 (M6 part B, ADR-0023):
   an attempt's ToolSet holds only the MCP tools its caps allow, and the harness approves those
   calls without asking (`ToolApproval.reason` "granted by --allow-mcp"); `--allow-net` is still
   not enforced until a network-aware sandbox exists.
7. Glob dialect: `*` within a segment, `?` one char, `**` whole segment (zero or more segments,
   one or more when trailing); a small pure matcher in aos-core, since I6 forbids globset there.

## Consequences
- Easier: a node cannot silently edit files outside its plan; denials are visible in the attempt
  log and in `aos solve` output, and the agent gets an actionable error with the allowed globs.
- Harder: under a non-interactive approver (evals, no TTY) every unconfined bash call of a scoped
  node whose writes the classifier cannot prove is denied; under bubblewrap (the default) bash runs
  and the post-attempt check catches out-of-scope writes after the fact, at the cost of a failed
  attempt and an escalation.
- Gaps of the post-attempt check: no check outside a git repository; gitignored paths (e.g.
  `target/`) are invisible to `git status` and never reverted; a non-UTF-8 path may not round-trip;
  a path that became a directory, or whose parent became a symlink, is reported as not reverted.
- The caps and grants are not logged; resume and follow-ups depend on the caller passing them again.
- Write targets are lexical: a write through an in-root symlinked directory is matched against the
  link path, not the real target.
- Must hold: denial happens before any guard question, approval or tool effect
  (crates/aos-harness/tests/capabilities.rs::write_outside_scope_is_denied_and_logged).

## Alternatives considered
- Deny out-of-scope bash outright: the classifier is conservative and often returns Unknown, so
  this would block most shell use; asking the owner keeps the ADR-0014 path.
- Ask the approver for confined bash too (the first version): denied `cargo test` in every scoped
  node of a non-interactive run; replaced by the post-attempt check.
- Treat an empty scope as "write nothing": breaks every existing plan and every planner answer that
  omits `write`; deferred until planners reliably fill it.
- globset in aos-core: violates I6 (aos-core deps are serde, serde_json, thiserror only).
- Enforce in the tools themselves: each tool would need the caps; the harness gate also covers
  future MCP tools through the `Unknown` default.

## Revisit when
- Eval runs show scoped nodes failing because bash calls were denied for approval (more than 1 in
  10 scoped attempts), or when the owner wants an empty scope to mean read-only.
- The MCP client (ADR-0023) lands and `allows_mcp` must gate calls, or parallel nodes need
  ScopeOverlap checks.
