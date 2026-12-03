---
id: negative-rg-check-matches-required-attribute
type: gotcha
title: Bare negative rg verify matches the required forbid(unsafe_code) attribute
summary: A card verify `! rg 'unsafe'` fails on the required #![forbid(unsafe_code)]; the card cannot pass without removing the attribute. Planner: anchor negative checks to forbidden forms.
tags: [gotcha, planner, verify, rust]
related: [aos-sandbox]
sources: [tasks/T-0041.json, tasks/reports/T-0041.md, crates/aos-sandbox/src/lib.rs, T-0041, T-0047, T-0061]
status: active
confidence: verified
last_verified: 2026-12-04@4ab355f
---
**Symptom:** attempt 1 of T-0041 (sonnet/medium) could not pass verify `! rg -n 'Unimplemented|unsafe' crates/aos-sandbox/src`. `rg` matched `crates/aos-sandbox/src/lib.rs:8`, the required `#![forbid(unsafe_code)]`, so the negative check failed. The implementer's report still claimed the search was clean.

**Cause:** a negative `rg` over a whole crate also matches the words in attributes and identifiers the card requires to stay, such as `forbid(unsafe_code)`. The planner wrote the check on the bare keyword and did not run it against the current tree.

**Fix:** write the negative check on the forbidden forms only, for example `! rg -n 'unsafe\s*(\{|fn|impl|trait|extern)'`, and add a positive `rg -q 'forbid\(unsafe_code\)' <lib.rs>` for the attribute. Check the report's verify output against the real exit codes, not the claim. Applied in T-0041 (2026-11-30).

**Same class, T-0061 (2026-12-04):** card `verify` strings live as JSON, so a regex copied raw keeps
its JSON escaping. `rg -q '///.*\\((test: |unchecked\\))'` (doubled backslash) exited 1 where the decoded
`\(` form exits 0. Read the verify list decoded with `jq -r '.verify[]' tasks/T-NNNN.json` and run those
lines, never a raw copy.

**Detect earlier:** planner-side. Before writing a card, run every negative verify command on the current tree and confirm it exits 1 only because nothing forbidden is present. If a required line is matched, narrow the pattern. A required attribute, comment or name in the scope should have a positive check of its own.
