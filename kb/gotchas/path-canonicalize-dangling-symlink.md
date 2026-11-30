---
id: path-canonicalize-dangling-symlink
type: gotcha
title: canonicalize errors on dangling symlinks, so "climb on error" escapes root
summary: Path confinement that climbs to the parent on any canonicalize error accepts a dangling symlink to an outside path; use symlink_metadata to tell missing from dangling.
tags: [gotcha, tools, security, paths]
related: [aos-tools]
sources: [crates/aos-tools/src/path.rs::resolve, crates/aos-tools/src/path.rs::tests, T-0040, tasks/reports/T-0040.md]
status: active
confidence: verified
last_verified: 2026-11-30@b682371
---
**Symptom:** a model-requested path through a symlink inside the workdir that points to a missing
file outside it (for example `evil -> /outside/missing`, or a dangling directory link `d -> /outside`)
resolves as inside root. A write then lands outside `--workdir`.

**Cause:** `Path::canonicalize` fails with NotFound both for a truly missing path and for a symlink
whose target is missing. A loop that climbs to the existing parent on any canonicalize error treats
the dangling link as "new file" and never checks where it points.

**Fix:** walk the components below root with `std::fs::symlink_metadata`. Only NotFound on the
component ends the walk (the rest of the path is new). For a symlink component, `canonicalize` must
succeed and the result must start with root; otherwise return `OutsideRoot`. Any other stat error
is `OutsideRoot` too (fail-safe). Implemented in `crates/aos-tools/src/path.rs::resolve`.

**Detect earlier:** `crates/aos-tools/src/path.rs::tests::symlink_escape_rejected` covers the dangling
file link, the dangling directory link, a chain of links ending dangling outside, and an escape
behind an in-root link. Any new confinement check must keep these cases red-to-green. The first
attempt of T-0040 (sonnet) failed on this exact case because no test covered it.
