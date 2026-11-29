---
paths:
  - "tasks/**"
---
# Task card rules

- Cards are `tasks/T-NNNN.json`, validated by `tasks/schema.json` via `scripts/task.sh validate`.
  Edit them with `jq` or whole-file writes; keep keys in schema order.
- Only aos-planner creates cards or changes goal/acceptance/scope. Implementers may only append to
  `attempts[]` and change `status` through `scripts/task.sh`.
- `acceptance`: 1–5 items, each checkable by a command or by the existence/content of a named file.
- `scope.read` / `scope.write` are bash globs relative to the repo root. Cards that can run in
  parallel must have non-overlapping `scope.write` (`scripts/task.sh conflicts`).
- `verify`: shell commands run from the repo root; all must exit 0. The implementer Stop hook and
  the reviewer both run them.
- `complexity` 1–5 picks the starting tier (docs/ARCHITECTURE.md, routing ladder); the planner
  records the chosen `tier`, `effort`, `advisor`.
- `attempts[]` entries: `{n, tier, effort, advisor, result: pass|fail|blocked, reason, report, date}`.
- Reports: `tasks/reports/T-NNNN.md` with every section of `tasks/reports/_TEMPLATE.md`.
- Status flow: todo → in_progress → review → done; any → blocked (returned to the planner).
