#!/usr/bin/env bash
# SessionStart (startup|resume|compact|clear): print KB index head, the active card, recent journal.
set -uo pipefail
source "$(dirname "$0")/lib.sh"

input=$(cat 2>/dev/null || true)
src=$(jq -r '.source // "unknown"' <<<"$input" 2>/dev/null || echo unknown)

echo "== AOS session context (source: $src) =="
echo
echo "-- kb/INDEX.md (head) --"
if [[ -f $ROOT/kb/INDEX.md ]]; then head -n 40 "$ROOT/kb/INDEX.md"; else echo "(missing: run scripts/kb-index.sh)"; fi
echo
echo "-- Active card --"
if active=$(aos_active_task); then
  card=$(aos_card_path "$active")
  if [[ -f $card ]]; then
    jq -r '"\(.id): \(.title) [\(.status), \(.tier)/\(.effort)]\nGoal: \(.goal)\nAcceptance:\n" + (.acceptance | map("  - " + .) | join("\n"))' "$card"
  else
    echo "$active (card file missing)"
  fi
else
  echo "none (scripts/task.sh status lists cards)"
fi
echo
echo "-- Journal (last 5) --"
latest=$(ls -1 "$ROOT"/kb/journal/*.md 2>/dev/null | sort | tail -n 1)
if [[ -n $latest ]]; then grep -E '^- ' "$latest" | tail -n 5; else echo "(empty)"; fi
exit 0
