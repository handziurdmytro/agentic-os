#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
evals="$root/evals"
arm=""
tasks="E01,E02,E04"
n=1
budget="0.50"
live=0

usage() {
  echo "usage: evals/run.sh --arm aos|baseline-opus|reference [--tasks E01,E02,E04] [--n 1] [--budget-usd 0.50] [--live]" >&2
  exit 2
}

while [ $# -gt 0 ]; do
  case "$1" in
    --arm) arm="$2"; shift 2 ;;
    --tasks) tasks="$2"; shift 2 ;;
    --n) n="$2"; shift 2 ;;
    --budget-usd) budget="$2"; shift 2 ;;
    --live) live=1; shift ;;
    *) usage ;;
  esac
done
case "$arm" in aos|baseline-opus|reference) ;; *) usage ;; esac

IFS=',' read -r -a task_ids <<< "$tasks"
runs_total=$(( ${#task_ids[@]} * n ))
cap="$(awk -v b="$budget" -v r="$runs_total" 'BEGIN { printf "%.4f", b / r }')"
json="$evals/tasks.json"
tmp="$evals/.tmp"
date_s="$(date +%F)"
out="$evals/results/$date_s-$arm.jsonl"

arm_cmd() {
  case "$arm" in
    aos) echo "AOS_MAX_SPEND_USD=$cap target/debug/aos-cli solve \"\$(cat prompt.md)\" --workdir <dir> --planner-model claude-haiku-5-5 --db <dir>.db" ;;
    baseline-opus) echo "claude -p \"\$(cat prompt.md)\" --model claude-opus-5-5 --output-format json --max-budget-usd $cap --dangerously-skip-permissions" ;;
    reference) echo "git apply solution.patch (no cost)" ;;
  esac
}

if [ "$arm" = "aos" ] && awk -v c="$cap" 'BEGIN { exit !(c < 0.50) }'; then
  echo "warning: \$$cap per run is below \$0.50; aos reserves the worst case of each call (16000 output tokens, about \$0.35 on opus, \$0.18 on sonnet) before sending, so escalated attempts stop with budget_exceeded. Unused reservation is not spent." >&2
fi

if [ "$live" -eq 0 ] && [ "$arm" != "reference" ]; then
  echo "plan (dry run, nothing is called; add --live to spend money)"
  echo "arm:            $arm"
  echo "tasks:          ${task_ids[*]} x n=$n = $runs_total runs"
  echo "budget:         \$$budget total, \$$cap per run"
  echo "per-run command: $(arm_cmd)"
  echo "results:        $out"
  exit 0
fi

mkdir -p "$tmp" "$evals/results"
commit="$(git -C "$root" rev-parse --short HEAD)"
spent="0"
runs=0
verified_n=0

scope_ok() {
  local dir="$1" allowed="$2" f p ok
  git -C "$dir" add -A
  while IFS= read -r f; do
    [ -z "$f" ] && continue
    ok=1
    while IFS= read -r p; do
      case "$f" in $p) ok=0 ;; esac
    done <<< "$allowed"
    [ "$ok" -eq 0 ] || { echo "out of scope: $f" >&2; return 1; }
  done < <(git -C "$dir" diff --cached --name-only base)
}

run_one() {
  local id="$1" k="$2" fx dir allowed timeout_min start rc=0 cost="0" log
  fx="$evals/fixtures/$id"
  dir="$tmp/$date_s-$arm-$id-$k"
  rm -rf "$dir" "$dir.db"
  mkdir -p "$dir"
  rsync -a --exclude check --exclude prompt.md --exclude solution.patch --exclude target "$fx/" "$dir/"
  git -C "$dir" init -q
  git -C "$dir" add -A
  git -C "$dir" -c user.name=eval -c user.email=eval@localhost commit -qm base
  git -C "$dir" tag base
  allowed="$(jq -r --arg id "$id" '.tasks[] | select(.id==$id) | .allowed_paths[]' "$json")"
  timeout_min="$(jq -r '.defaults.timeout_min' "$json")"
  log="$dir.log"
  start=$(date +%s)
  case "$arm" in
    aos)
      (cd "$root" && AOS_MAX_SPEND_USD="$cap" timeout "${timeout_min}m" target/debug/aos-cli solve "$(cat "$fx/prompt.md")" \
        --workdir "$dir" --planner-model claude-haiku-5-5 --db "$dir.db") > "$log" 2>&1 || rc=$?
      cost="$(grep -o 'total cost \$[0-9.]*' "$log" | tail -1 | sed 's/.*\$//' || true)"
      ;;
    baseline-opus)
      (cd "$dir" && timeout "${timeout_min}m" claude -p "$(cat "$fx/prompt.md")" --model claude-opus-5-5 \
        --output-format json --max-budget-usd "$cap" --dangerously-skip-permissions) > "$log" 2>&1 || rc=$?
      cost="$(jq -r '.total_cost_usd // 0' "$log" 2>/dev/null || echo 0)"
      ;;
    reference)
      git -C "$dir" apply "$fx/solution.patch"
      ;;
  esac
  [ -n "$cost" ] || cost="0"
  local wall=$(( $(date +%s) - start ))
  local t_ok=true s_ok=false h_ok=false g_ok=false
  [ "$rc" -ne 124 ] || t_ok=false
  scope_ok "$dir" "$allowed" && s_ok=true
  git -C "$dir" reset -q
  bash "$fx/check/check.sh" "$dir" > "$dir.check.log" 2>&1 && h_ok=true
  (cd "$dir" && cargo test -q) > "$dir.test.log" 2>&1 && g_ok=true
  local v=false
  if $t_ok && $s_ok && $h_ok && $g_ok; then v=true; fi
  jq -nc --arg task "$id" --arg arm "$arm" --argjson run "$k" --argjson verified "$v" \
    --argjson hidden "$h_ok" --argjson gate "$g_ok" --argjson scope "$s_ok" --argjson timeout "$t_ok" \
    --argjson cost "$cost" --argjson wall "$wall" --arg commit "$commit" \
    '{task:$task,arm:$arm,run:$run,verified:$verified,checks:{hidden:$hidden,gate:$gate,scope:$scope,timeout:$timeout},cost_usd:$cost,wall_s:$wall,commit:$commit}' >> "$out"
  echo "$id run $k: verified=$v hidden=$h_ok test=$g_ok scope=$s_ok in_time=$t_ok cost=\$$cost wall=${wall}s"
  spent="$(awk -v a="$spent" -v b="$cost" 'BEGIN { printf "%.6f", a + b }')"
  runs=$((runs + 1))
  if [ "$v" = true ]; then verified_n=$((verified_n + 1)); fi
}

stopped=0
for k in $(seq "$n"); do
  for id in "${task_ids[@]}"; do
    if awk -v s="$spent" -v b="$budget" 'BEGIN { exit !(s >= b) }'; then
      echo "budget \$$budget reached, stopping"
      stopped=1
      break 2
    fi
    run_one "$id" "$k"
  done
done

echo "---"
echo "arm: $arm  runs: $runs  verified: $verified_n"
awk -v r="$runs" -v v="$verified_n" -v s="$spent" 'BEGIN {
  printf "success rate: %.0f%%\n", (r ? 100 * v / r : 0)
  printf "total cost: $%.4f\n", s
  if (v > 0) printf "cost per verified task: $%.4f\n", s / v; else print "cost per verified task: n/a (no verified runs)"
}'
[ "$stopped" -eq 0 ] || echo "stopped early by budget"
