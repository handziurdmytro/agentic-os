---
id: adr-0014-irreversible-tool-approval-and-sandbox-policy
type: adr
title: Irreversible-tool approval and sandbox policy for bash
summary: No auto-approve flag; non-interactive means deny; bash is Reversible only under bubblewrap with no network, else Irreversible; the bwrap profile never falls back to unconfined.
tags: [decision, security, sandbox, approval, tools, aos-tools, aos-sandbox, aos-cli]
related: [adr-0002-event-log-source-of-truth, adr-0013-event-vocabulary-tool-call-protocol, adr-0009-provider-neutral-model-seam, adr-0017-per-call-shell-risk-classification, aos-tools, aos-sandbox, aos-harness, aos-cli, invariants]
sources: [tasks/T-0041.json, tasks/T-0045.json, tasks/T-0046.json, tasks/T-0047.json, tasks/T-0049.json, tasks/T-0052.json, crates/aos-tools/src/lib.rs, crates/aos-sandbox/src/lib.rs, CLAUDE.md]
status: draft
confidence: inferred
last_verified: 2026-11-30@a48a5fc
decision: proposed
---
# ADR-0014: Irreversible-tool approval and sandbox policy for bash

Date: 2026-11-30 · Decision: proposed (owner not yet asked) · Deciders: aos-librarian drafting from cards T-0041, T-0045, T-0046, T-0047, T-0049, T-0052

## Context
Tools are classed by `Risk` (ReadOnly, Reversible, Irreversible; `crates/aos-tools/src/lib.rs`).
`bash` can do anything the user can, so it cannot be classed by its command text: a command
parser would be unreliable. Its risk must come from the confinement it runs under. CLAUDE.md
requires that a scope or policy gap stops the work and is reported, never routed around. An
unattended run with no human present must not be able to run irreversible actions.

## Decision
1. Risk for `bash` follows confinement. `Bash` is `Reversible` only when the sandbox is
   `Confinement::Bubblewrap` and network is off; otherwise `Irreversible` (T-0045, T-0052
   `bash_is_confined`). File writes (`write_file`, `edit_file`) are Reversible and are checked by the
   read-before-write staleness rule.
2. Irreversible calls require `Approver::approve`. The default in the harness is `DenyAll`. A denied
   call is not executed and is logged as `ToolFinished { is_error: true }` (T-0046, ADR-0013).
3. The terminal approver prompts only when stdin and stderr are both TTYs. When not interactive it
   returns deny without reading input or printing a prompt. Only `y` or `yes` (trimmed,
   case-insensitive) allows; EOF or a read error denies (T-0049).
4. No auto-approve option exists in M2: no flag, environment variable or config key that answers yes
   to an irreversible call.
5. Bubblewrap profile (`bwrap_argv`, T-0047): `--unshare-all`, network shared only when the request
   says so; `--clearenv` with an allowlist; `HOME` set to the root, never the user's home; `/usr` and
   system directories read-only; `/proc`, `/dev` and a `/tmp` tmpfs; only the root bound read-write.
   Neither the user's home nor `/` is ever bound as a whole.
6. Probe and no fallback: `LocalSandbox::create` runs a probe; any failure is `Error::Unavailable`.
   It never runs unconfined in place of a requested bwrap sandbox.
7. CLI defaults (T-0052): `--sandbox bwrap` is the default. If bwrap is unavailable the command exits 2
   before creating a session, with the message naming `--sandbox none`, which makes every bash call
   need approval. `--network` is off by default; `--ro-path` adds read-only paths for toolchains.

## Consequences
- The safe path (bash without approval) needs bwrap installed and no network. Builds that fetch
  dependencies need `--network` or a vendored tree, which makes bash Irreversible again.
- Toolchains outside the system directories are unreadable unless passed with `--ro-path` (inferred
  from the bwrap profile; T-0052 README caveat).
- Resume does not log the sandbox choice in M2 (T-0052). Resume must be given the same
  `--sandbox`, `--ro-path` and `--network` flags, or bash risk can change between invocations.
  Tracked as a gap until the log records sandbox config.
- The probe runs `bwrap --unshare-all ... true` with a 5 s limit; a slow host fails closed.

## Alternatives considered
- Classify bash commands by pattern (rm, curl, ...): unreliable and easy to bypass. Rejected.
- Auto-approve flag for unattended runs: removes the only human check. Rejected for M2 (owner decision
  pending; see Revisit).
- Network allowed by default: widens exfiltration from every bash call. Rejected.
- Fall back to unconfined execution when bwrap is missing: a silent downgrade of the guarantee.
  Rejected; the card requires an error (`missing_bwrap_is_unavailable_not_fallback`).

## Revisit when
- The M3 kernel needs unattended runs. Answer with a written policy ADR (per-tool allow rules,
  logged), not a bare flag.
- Landlock or another sandbox backend is added: the bash risk rule must name it explicitly.
- Resume must reproduce sandbox settings from the log: record them in SessionStarted.
