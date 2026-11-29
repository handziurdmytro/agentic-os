---
name: kb-audit
description: Audit kb/ for stale entries, duplicates and broken links, and propose fixes.
disable-model-invocation: true
---
# /kb-audit

1. Run `scripts/kb-audit.sh` (deterministic: stale entries whose sources changed after
   `last_verified`, duplicate titles, unreferenced entries, lint problems).
2. For each stale entry: read the entry and `git log -p <last_verified sha>..HEAD -- <sources>`;
   decide still-true (propose a `last_verified` bump), changed (propose the edit), or wrong
   (propose deprecate/delete).
3. For duplicates: propose which entry survives and what merges into it.
4. For broken links or related ids: propose the corrected target.
5. Present the proposals as a list to the owner; apply only the ones approved, via /kb-write,
   then `scripts/kb-lint.sh && scripts/kb-index.sh`.
