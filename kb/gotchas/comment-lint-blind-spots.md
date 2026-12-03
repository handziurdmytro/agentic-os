---
id: comment-lint-blind-spots
type: gotcha
title: comment-lint.sh misses several comment forms and flags strings
summary: scripts/comment-lint.sh passes code with //x, /// after code or mid-line block comments, flags // inside strings, and ignores whitespace in strings for --same-code. Review those by hand.
tags: [gotcha, scripts, comments, lint]
related: []
sources: [scripts/comment-lint.sh, scripts/test-comment-lint.sh, tasks/T-0053.json, tasks/reports/T-0053.md]
status: active
confidence: verified
last_verified: 2026-12-04@4ab355f
---
**Symptom:** `scripts/comment-lint.sh` exits 0 on a file containing `fn a() {} //x`, `fn b() {} /// x`
or `fn c() {} /* x */`. It exits 1 on `let s = " // in string";` (R2 false positive). `--same-code`
reports no change when only whitespace inside a string literal changed.

**Cause:** R1 only looks at lines that start with `//`. R2 needs `//` followed by whitespace or end of
line after code, so `//x` and `///` after code are missed. R3 only looks at line start, so a mid-line
`/* */` is missed. R2 has no string awareness. `--same-code` deletes all whitespace before comparing.
`(test:` is matched only with a space after the colon, and a trailing comma in a ref list is accepted
silently. A `(test: ...)` split across two `///` lines is not matched either (T-0057). Probed on 2026-12-01 in a temp git repo; the `--same-code` string case is from the reviewer
of T-0053, not re-run.

**Fix:** until the patterns are widened, a reviewer checks these forms by hand with
`rg -n '//[^ /!]|/// |/\*' <paths>` (inferred: a grep over-approximation, not run as a gate). Do not
treat a green comment-lint as proof that no trailing or mid-line comment remains. Do not add a
string-aware rule without a self-test case for it.

**Detect earlier:** add the case to `scripts/test-comment-lint.sh` first (it currently covers the
clean forms and the listed negatives only), then widen the pattern until the case passes.
