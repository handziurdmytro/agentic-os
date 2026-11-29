#!/usr/bin/env bash
# Stop hook in the implementer subagents' frontmatter (runs as SubagentStop).
# Runs the active card's verify commands and checks that every file touched since
# `task.sh start` is inside the scope (Bash writes bypass the PreToolUse guard).
# On failure: {"decision":"block","reason":...}. After 3 consecutive blocks the stop is allowed
# so a stuck run ends and goes to review.
set -uo pipefail
source "$(dirname "$0")/lib.sh"

input=$(cat 2>/dev/null || true)
active_flag=$(jq -r '.stop_hook_active // false' <<<"$input" 2>/dev/null || echo false)

active=$(aos_active_task) || exit 0
card=$(aos_card_path "$active")
[[ -f $card ]] || exit 0

mkdir -p "$ROOT/.aos"
counter="$ROOT/.aos/stop-blocks-$active"
[[ $active_flag == true ]] || rm -f "$counter"
blocks=$(cat "$counter" 2>/dev/null || echo 0)
if [[ $active_flag == true && $blocks -ge 3 ]]; then
  echo "AOS: verify still failing after $blocks blocks; allowing stop so the run goes to review." >&2
  rm -f "$counter"
  exit 0
fi

log=$(mktemp)
trap 'rm -f "$log"' EXIT
fail=0
while IFS= read -r cmd; do
  [[ -z $cmd ]] && continue
  echo "\$ $cmd" >>"$log"
  if ! (cd "$ROOT" && bash -c "$cmd") >>"$log" 2>&1; then
    echo "FAILED: $cmd" >>"$log"
    fail=1
  fi
done < <(jq -r '.verify[]' "$card")

baseline="$ROOT/.aos/baseline-$active"
violations=()
while IFS=$'\t' read -r path hash; do
  [[ -z $path ]] && continue
  if [[ -f $baseline ]] && grep -qxF "$path"$'\t'"$hash" "$baseline"; then continue; fi
  aos_in_scope "$path" "$card" || violations+=("$path")
done < <(aos_dirty_snapshot)
if ((${#violations[@]})); then
  { echo "SCOPE: files changed outside scope.write of $active:"; printf '  %s\n' "${violations[@]}"
    echo "Revert them, or stop and report the scope gap."; } >>"$log"
  fail=1
fi

if ((fail)); then
  echo $((blocks + 1)) >"$counter"
  jq -n --arg r "$(tail -n 60 "$log")" '{decision: "block", reason: ("verify failed for the active card:\n" + $r)}'
  exit 0
fi
rm -f "$counter"
exit 0
