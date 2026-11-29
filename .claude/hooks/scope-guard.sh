#!/usr/bin/env bash
# PreToolUse on Edit|Write|MultiEdit|NotebookEdit.
# When .aos/active-task exists, block (exit 2) any write outside the card's scope.write, tasks/**, kb/**.
set -uo pipefail
source "$(dirname "$0")/lib.sh"

input=$(cat)
file=$(jq -r '.tool_input.file_path // .tool_input.notebook_path // empty' <<<"$input" 2>/dev/null)
[[ -z $file ]] && exit 0

active=$(aos_active_task) || exit 0
card=$(aos_card_path "$active")
if [[ ! -f $card ]]; then
  echo "AOS scope guard: active task '$active' has no card at tasks/$active.json. Fix .aos/active-task." >&2
  exit 2
fi

rel=$(aos_rel "$file")
if aos_in_scope "$rel" "$card"; then
  exit 0
fi

{
  echo "AOS scope guard: '$rel' is outside the write scope of $active."
  echo "Allowed: $(aos_allowed_globs "$card" | paste -sd' ' -)"
  echo "If the scope is wrong, stop and report the gap in tasks/reports/$active.md. Do not use Bash to write it."
} >&2
exit 2
