#!/usr/bin/env bash
# Stop hook (settings.json): if kb/ changed, lint it and regenerate kb/INDEX.md.
set -uo pipefail
source "$(dirname "$0")/lib.sh"

input=$(cat 2>/dev/null || true)
active_flag=$(jq -r '.stop_hook_active // false' <<<"$input" 2>/dev/null || echo false)

changed=$(git -C "$ROOT" status --porcelain=v1 -uall -- kb/ 2>/dev/null | grep -v ' kb/INDEX.md$' || true)
[[ -z $changed ]] && exit 0

if ! out=$("$ROOT/scripts/kb-lint.sh" 2>&1); then
  if [[ $active_flag == true ]]; then
    echo "AOS: kb-lint still failing; not blocking twice:" >&2
    printf '%s\n' "$out" | tail -n 20 >&2
    exit 0
  fi
  jq -n --arg r "$(printf '%s\n' "$out" | tail -n 40)" '{decision: "block", reason: ("kb/ changed and scripts/kb-lint.sh failed:\n" + $r)}'
  exit 0
fi
"$ROOT/scripts/kb-index.sh" >/dev/null 2>&1 || echo "AOS: kb-index.sh failed" >&2
exit 0
