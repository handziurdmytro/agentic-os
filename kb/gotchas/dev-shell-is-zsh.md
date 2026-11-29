---
id: dev-shell-is-zsh
type: gotcha
title: Agent Bash tool runs zsh, not bash
summary: On the dev host the Bash tool's shell is zsh; bash-only syntax in one-liners fails with parse errors. Put logic in scripts with a bash shebang, or pipe into bash.
tags: [gotcha, harness, shell]
related: []
sources: [scripts/check.sh]
status: active
confidence: verified
last_verified: 2026-11-29@0000000
---
**Symptom:** `(eval):84: parse error near '}'` from a long inline command that is valid bash
(observed 2026-11-29 writing kb/ with shell functions and heredocs).

**Cause:** the agent's Bash tool runs the user's login shell, `/usr/bin/zsh` on this host.

**Fix:** keep logic in `scripts/*.sh` (`#!/usr/bin/env bash`), or run `bash <<'EOF' ... EOF`.
Hooks are invoked by path, so their shebang applies.

**Detect earlier:** `ps -p $$ -o comm=` at session start.
