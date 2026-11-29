---
id: scope-glob-star-crosses-slash
type: gotcha
title: Scope glob * also matches /
summary: Card scope globs are matched with bash [[ path == glob ]], where * crosses directories; src/*.rs also covers src/a/b.rs. Write precise globs.
tags: [gotcha, harness, tasks, scope]
related: [invariants]
sources: [.claude/hooks/lib.sh::aos_in_scope, scripts/test-hooks.sh]
status: active
confidence: verified
last_verified: 2026-11-29@0000000
---
**Symptom:** a write outside the intended directory is not blocked by the scope guard.

**Cause:** `aos_in_scope` (.claude/hooks/lib.sh) uses bash pattern matching, not globstar pathname
expansion: `*` matches any characters including `/`, so `a/*` ≡ `a/**`.

**Fix:** write scopes as exact files or `dir/**`; for a single file list it explicitly.
`scripts/task.sh conflicts` compares the literal prefix before the first glob character.

**Detect earlier:** `scripts/test-hooks.sh` covers in-scope, out-of-scope and traversal paths.
