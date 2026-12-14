---
id: adr-0026-parallel-nodes-in-worktrees
type: adr
title: Parallel task nodes, each attempt in its own git worktree
summary: With --parallel N>1 the kernel runs up to N ready nodes whose write globs cannot overlap, each attempt in a detached worktree of a workdir snapshot, and applies passed patches to the workdir in order.
tags: [decision, kernel, sandbox, concurrency, aos-kernel, aos-sandbox, aos-cli]
related: [aos-kernel, aos-sandbox, aos-cli, aos-ui, adr-0024-capability-enforcement, adr-0001-modular-monolith, adr-0002-event-log-source-of-truth]
sources: [crates/aos-kernel/src/parallel.rs, crates/aos-kernel/src/lib.rs::SolveOpts, crates/aos-kernel/src/lib.rs::WorktreeDeps, crates/aos-sandbox/src/local.rs::remove_worktree, crates/aos-kernel/tests/parallel.rs, crates/aos-sandbox/tests/local.rs, crates/aos-cli/src/args.rs]
status: active
confidence: verified
last_verified: 2026-12-14@ee67b28
decision: proposed
---
# ADR-0026: Parallel task nodes, each attempt in its own git worktree

Date: 2026-12-14 · Decision: proposed, awaiting the owner · Deciders: owner, M7 part A

## Context
Until M7 the kernel ran ready nodes one at a time in the user's workdir. Independent nodes waited
for each other, and an attempt that failed left its edits for the next node to trip over.
Parallel attempts cannot share one directory: verify commands and the post-attempt scope check
(ADR-0024) would see the other node's half-done edits.

## Decision
1. `SolveOpts.parallel` (default 1, clamped to `MAX_PARALLEL` 8; `aos solve --parallel N`, `parallel`
   in the solve and follow-up API bodies, 1..=8 else exit 2 / HTTP 400). 1 keeps the in-place,
   sequential path unchanged: no snapshot, no worktree, same events.
2. N > 1 runs only when `LocalKernel::with_worktrees` was given and the workdir is the top level
   of a git repo; otherwise it runs sequentially and says so through `tracing::info`.
3. Scheduling: up to N ready nodes at once, scanned in planner order. A node waits while
   `scopes_may_overlap` is true against any running node: an empty write scope overlaps everything,
   and two globs overlap unless their literal leading directory components diverge (wildcard
   components, `..` and absolute paths count as overlap).
4. Each attempt snapshots the workdir as a commit object without touching branch, HEAD, index or
   refs (temporary `GIT_INDEX_FILE`, `read-tree HEAD`, `add -A`, `write-tree`, `commit-tree -p HEAD`,
   author `aos`), then `LocalSandbox::create` with `base_rev` = that commit and
   `worktree` = `<state dir>/worktrees/<request>/<node>-<attempt>` runs `git worktree add --detach`.
   Agent tools, scope check, `cargo fmt`, context assembly and verify all use the worktree.
5. After a pass, the patch (`add -A` in the worktree, `diff --cached --binary --no-renames <base>`)
   goes to the workdir with `git apply --check`, then `git apply` (no index, no commit). Snapshots and
   merges share one lock, so merges are serialized in completion order. A refused patch fails the
   attempt with `merge conflict: <files>` and escalates; the retry snapshots again.
6. Worktrees are removed after every attempt (`git worktree remove --force`, then remove the dir,
   then `worktree prune`). A request dir carries an `owner` file with the pid; the next parallel
   solve prunes request dirs whose owner is dead or is this process but no longer live.

7. Each snapshot commit is pinned by a ref `refs/aos/snapshots/<request>/<n>` (created with
   `git update-ref`; branches, HEAD and the index are untouched) and the refs are deleted when the
   request ends on any path, so `git gc` cannot prune a base a worker (local or remote) still needs.
   A hard kill leaves them; the next solve does not yet sweep them. Gap.

## Consequences
- Request-level budget stays correct (the ledger reserves before each call), but per-attempt caps
  (`begin_attempt`) are skipped in parallel mode: the ledger has one attempt slot. Gap.
- A `Stop` (budget, failure, cancel) from one node cancels the others through an internal token;
  their attempts are recorded `interrupted` with reason `cancelled`; the first stop wins.
- Gitignored files (target/, .env) are not in the snapshot: each worktree builds from scratch.
  N parallel cargo builds cost N target dirs and N times the memory; keep the default 1 on
  small machines.
- Under bubblewrap the repo's `.git` is bound read-only so git works inside the worktree; git
  commands that write the worktree index inside the sandbox fail (unchecked).

## Alternatives considered
- Copying the workdir per node: slow, loses git's diff/apply conflict detection.
- Committing to a branch per node and merging: changes the user's refs, which AOS must not do.
- Running parallel nodes in place with disjoint scopes: the scope check and verify see other nodes' edits.

## Revisit when
Per-attempt caps are needed in parallel mode, or the merge order should follow the plan, or
nodes should share a cargo target dir.
