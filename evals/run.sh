#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
evals="$root/evals"
arm=""
tasks=""
n=1
budget="2.00"
cap="0.70"
live=0
rescore=""
check_parent=0

usage() {
  echo "usage: evals/run.sh --arm aos|baseline-opus|reference|aos-self|baseline-opus-self|reference-self [--tasks E01,E02,E04] [--n 1] [--run-cap-usd 0.70] [--budget-usd 2.00] [--live] [--check-parent] [--rescore results/<file>.jsonl]" >&2
  exit 2
}

while [ $# -gt 0 ]; do
  case "$1" in
    --arm) arm="$2"; shift 2 ;;
    --tasks) tasks="$2"; shift 2 ;;
    --n) n="$2"; shift 2 ;;
    --run-cap-usd) cap="$2"; shift 2 ;;
    --budget-usd) budget="$2"; shift 2 ;;
    --live) live=1; shift ;;
    --check-parent) check_parent=1; shift ;;
    --rescore) rescore="$2"; shift 2 ;;
    *) usage ;;
  esac
done
case "$arm" in aos|baseline-opus|reference|aos-self|baseline-opus-self|reference-self) ;; *) usage ;; esac
self_json="$evals/self/tasks.json"
case "$arm" in *-self) export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}" ;; esac
case "$arm" in
  *-self)
    [ -z "$rescore" ] || { echo "--rescore is not supported for the self arms" >&2; exit 2; }
    if [ -z "$tasks" ]; then
      if [ "$arm" = "reference-self" ]; then
        echo "reference-self builds and tests at historical commits; name the cards explicitly with --tasks (see evals/README.md, Self-hosting eval)" >&2
        exit 2
      fi
      tasks="$(jq -r '.default_set | join(",")' "$self_json")"
    fi
    ;;
  *) [ -n "$tasks" ] || tasks="E01,E02,E04" ;;
esac

IFS=',' read -r -a task_ids <<< "$tasks"
runs_total=$(( ${#task_ids[@]} * n ))
json="$evals/tasks.json"
tmp="$evals/.tmp"
date_s="$(date +%F)"
out="$evals/results/$date_s-$arm.jsonl"
allowed_tools='Read,Edit,Write,Glob,Grep,Bash(cargo:*),Bash(ls:*),Bash(cat:*),Bash(grep:*),Bash(rg:*),Bash(find:*),Bash(sed -n:*)'

arm_cmd() {
  case "$arm" in
    aos) echo "AOS_MAX_SPEND_USD=$cap target/debug/aos-cli solve \"\$(cat prompt.md)\" --workdir <dir> --planner-model claude-haiku-5-5 --db <dir>.db" ;;
    baseline-opus) echo "claude --bare -p \"\$(cat prompt.md)\" --model claude-opus-5-5 --output-format json --max-budget-usd $cap --permission-mode acceptEdits --permission-prompts none --setting-sources project --allowedTools '$allowed_tools'" ;;
    reference) echo "git apply solution.patch (no cost)" ;;
    aos-self) echo "git worktree add --detach <dir> <parent>; write the pre-work card to <dir>/tasks/<id>.json; target/debug/aos-cli card run <id> --workdir <dir> --db <dir>.db --budget-usd $cap --sandbox-env CARGO_BUILD_JOBS=2; then the card's verify commands and comment-lint in <dir>" ;;
    baseline-opus-self) echo "git worktree add --detach <dir> <parent>; claude --bare -p \"<card text>\" --model claude-opus-5-5 --output-format json --max-budget-usd $cap --permission-mode acceptEdits --permission-prompts none --setting-sources project --allowedTools '$allowed_tools' (in <dir>); then the card's verify commands and comment-lint in <dir>" ;;
    reference-self) echo "git worktree add --detach <dir> <commit>; the card's verify commands and comment-lint in <dir> (no cost, runs cargo)" ;;
  esac
}

if { [ "$arm" = "aos" ] || [ "$arm" = "aos-self" ]; } && awk -v c="$cap" 'BEGIN { exit !(c < 0.70) }'; then
  echo "warning: \$$cap per run is below \$0.70; aos reserves the worst case of each call before sending (16000 output tokens plus the rung's context input, about \$0.58 on opus, \$0.26 on sonnet), so an escalation to opus after a few cents of spend stops with budget_exceeded. Unused reservation is not spent." >&2
fi

if [ "$live" -eq 0 ] && [ "$arm" != "reference" ] && [ "$arm" != "reference-self" ] && [ -z "$rescore" ]; then
  echo "plan (dry run, nothing is called; add --live to spend money)"
  echo "arm:            $arm"
  echo "tasks:          ${task_ids[*]} x n=$n = $runs_total runs"
  echo "run cap:        \$$cap per run"
  echo "budget:         \$$budget total (a run starts only if spent + run cap <= budget, so the total never exceeds it)"
  echo "per-run command: $(arm_cmd)"
  echo "results:        $out"
  exit 0
fi

if [ "$live" -eq 1 ] && { [ "$arm" = "baseline-opus" ] || [ "$arm" = "baseline-opus-self" ]; } && [ -z "${ANTHROPIC_API_KEY:-}" ]; then
  echo "ANTHROPIC_API_KEY is required for the baseline arm (claude --bare reads no OAuth or keychain)" >&2
  exit 2
fi

mkdir -p "$tmp" "$evals/results"
commit="$(git -C "$root" rev-parse --short HEAD)"
commit_now="$commit"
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

lint_hits() {
  local script="$1" dir="$2"
  shift 2
  [ "$#" -gt 0 ] || { echo 0; return 0; }
  (cd "$dir" && bash "$script" "$@" 2>/dev/null | grep -c . || true)
}

self_changed() {
  local dir="$1"
  { git -C "$dir" diff --name-only HEAD; git -C "$dir" ls-files -o --exclude-standard; } | grep -vE '^(tasks|kb)/' | LC_ALL=C sort -u
}

self_scope_ok() {
  local dir="$1" id="$2" f p ok
  while IFS= read -r f; do
    [ -z "$f" ] && continue
    ok=1
    while IFS= read -r p; do
      case "$f" in $p) ok=0 ;; esac
    done < <(jq -r --arg id "$id" '.tasks[] | select(.id==$id) | .card.scope.write[]' "$self_json")
    [ "$ok" -eq 0 ] || { echo "out of scope: $f" >&2; return 1; }
  done < <(self_changed "$dir")
}

self_hidden() {
  local dir="$1" id="$2" base="$3" log="$4" ok=true cmd f n0 n1 base_dir
  : > "$log"
  while IFS= read -r cmd; do
    [ -z "$cmd" ] && continue
    echo "\$ $cmd" >> "$log"
    (cd "$dir" && bash -c "$cmd") >> "$log" 2>&1 || ok=false
  done < <(jq -r --arg id "$id" '.tasks[] | select(.id==$id) | .verify[]' "$self_json")
  local rs=()
  while IFS= read -r f; do
    case "$f" in *.rs) [ -f "$dir/$f" ] && rs+=("$f") ;; esac
  done < <(self_changed "$dir")
  local lint_script="$dir.comment-lint.sh"
  if ! git -C "$dir" show "$base:scripts/comment-lint.sh" > "$lint_script" 2>/dev/null; then
    rm -f "$lint_script"
    echo "comment-lint: none at the parent commit, check skipped" >> "$log"
  elif [ "${#rs[@]}" -gt 0 ]; then
    base_dir="$dir.lint0"
    rm -rf "$base_dir"
    mkdir -p "$base_dir"
    git -C "$base_dir" init -q
    for f in "${rs[@]}"; do
      mkdir -p "$base_dir/$(dirname "$f")"
      git -C "$dir" show "$base:$f" > "$base_dir/$f" 2>/dev/null || : > "$base_dir/$f"
    done
    n0="$(lint_hits "$lint_script" "$base_dir" "${rs[@]}")"
    n1="$(lint_hits "$lint_script" "$dir" "${rs[@]}")"
    rm -rf "$base_dir"
    echo "comment-lint (rules of the parent commit): $n0 hit(s) before, $n1 after on ${#rs[@]} changed rust file(s)" >> "$log"
    [ "$n1" -le "$n0" ] || ok=false
  fi
  rm -f "$lint_script"
  $ok
}

self_prompt() {
  jq -r --arg id "$1" '.tasks[] | select(.id==$id) | .card
    | "Task card " + .id + ": " + .title + "\n\nGoal: " + .goal + "\n\nWhy: " + .why
      + "\n\nAcceptance:\n" + (.acceptance | map("- " + .) | join("\n"))
      + "\n\nYou may change only files matching: " + (.scope.write | join(", "))
      + "\nRead-only context: " + (.scope.read | join(", "))
      + "\n\nThe work is done when these commands pass from the repository root:\n" + (.verify | map("- " + .) | join("\n"))
      + "\n\nFollow the repository rules in CLAUDE.md and .claude/rules. Do not edit tasks/ or kb/."' "$self_json"
}

run_self_one() {
  local id="$1" k="$2" dir rev parent commit rc=0 cost="0" log start wall timeout_min=30 t_ok=true s_ok=false h_ok=false v=false
  local attempts="[]" decisions='{"count":0,"cost":0}' plan_cost=0 turns="" parent_fails=null
  dir="$tmp/$date_s-$arm-$id-$k"
  parent="$(jq -r --arg id "$id" '.tasks[] | select(.id==$id) | .parent' "$self_json")"
  commit="$(jq -r --arg id "$id" '.tasks[] | select(.id==$id) | .commit' "$self_json")"
  [ -n "$parent" ] || { echo "unknown self task $id" >&2; return 1; }
  rev="$parent"
  [ "$arm" != "reference-self" ] || rev="$commit"
  git -C "$root" worktree remove --force "$dir" 2>/dev/null || true
  rm -rf "$dir" "$dir.db"
  git -C "$root" worktree prune
  git -C "$root" worktree add -q --detach "$dir" "$rev"
  rm -rf "$dir/target"
  if [ "$arm" != "aos-self" ]; then
    mkdir -p "$tmp/self-target"
    ln -s "$tmp/self-target" "$dir/target"
  fi
  if [ "$arm" != "reference-self" ]; then
    jq --arg id "$id" '.tasks[] | select(.id==$id) | .card' "$self_json" > "$dir/tasks/$id.json"
  fi
  log="$dir.log"
  start=$(date +%s)
  case "$arm" in
    aos-self)
      (cd "$root" && timeout "${timeout_min}m" target/debug/aos-cli card run "$id" --workdir "$dir" --db "$dir.db" \
        --budget-usd "$cap" --sandbox-env CARGO_BUILD_JOBS=2) > "$log" 2>&1 || rc=$?
      cost="$(grep -o 'total cost \$[0-9.]*' "$log" | tail -1 | sed 's/.*\$//' || true)"
      ;;
    baseline-opus-self)
      (cd "$dir" && timeout "${timeout_min}m" claude --bare -p "$(self_prompt "$id")" --model claude-opus-5-5 \
        --output-format json --max-budget-usd "$cap" --permission-mode acceptEdits --permission-prompts none \
        --setting-sources project --allowedTools "$allowed_tools") > "$log" 2> "$log.err" || rc=$?
      cost="$(grep '^{' "$log" | tail -1 | jq -r '.total_cost_usd // 0' 2>/dev/null || echo 0)"
      turns="$(grep '^{' "$log" | tail -1 | jq -r '.num_turns // empty' 2>/dev/null || true)"
      ;;
    reference-self)
      if [ "$check_parent" -eq 1 ]; then
        git -C "$dir" checkout -q --detach "$parent"
        if self_hidden "$dir" "$id" "$parent" "$dir.parent.log"; then parent_fails=false; else parent_fails=true; fi
        git -C "$dir" checkout -q -f --detach "$commit"
        git -C "$dir" clean -qfd -e target
      fi
      ;;
  esac
  [ -n "$cost" ] || cost="0"
  wall=$(( $(date +%s) - start ))
  [ "$rc" -ne 124 ] || t_ok=false
  base="$parent"
  if [ "$arm" = "reference-self" ]; then
    s_ok=true
    base="$parent"
  else
    self_scope_ok "$dir" "$id" && s_ok=true
  fi
  self_hidden "$dir" "$id" "$base" "$dir.check.log" && h_ok=true
  if [ "$arm" = "aos-self" ] && command -v sqlite3 >/dev/null 2>&1 && [ -f "$dir.db" ]; then
    attempts="$(sqlite3 "$dir.db" "select event from events where kind='attempt_recorded'" 2>/dev/null \
      | jq -sc 'map(.kind | {model, effort, passed, cost})' 2>/dev/null || echo '[]')"
    [ -n "$attempts" ] || attempts="[]"
    decisions="$(sqlite3 "$dir.db" "select event from events where kind='decided'" 2>/dev/null \
      | jq -sc '{count: length, cost: (map(.kind.cost) | add // 0)}' 2>/dev/null || echo '{"count":0,"cost":0}')"
    [ -n "$decisions" ] || decisions='{"count":0,"cost":0}'
    plan_cost="$(sqlite3 "$dir.db" "select event from events where kind='planned'" 2>/dev/null \
      | jq -s 'map(.kind.cost) | add // 0' 2>/dev/null || echo 0)"
    [ -n "$plan_cost" ] || plan_cost=0
  fi
  if $t_ok && $s_ok && $h_ok; then v=true; fi
  jq -nc --arg task "$id" --arg arm "$arm" --argjson run "$k" --argjson verified "$v" \
    --argjson hidden "$h_ok" --argjson scope "$s_ok" --argjson timeout "$t_ok" --argjson parent_fails "$parent_fails" \
    --argjson cost "$cost" --argjson wall "$wall" --arg commit "$commit_now" --arg ref "$rev" --arg turns "$turns" \
    --argjson attempts "$attempts" --argjson decisions "$decisions" --argjson plan_cost "$plan_cost" \
    '{task:$task,arm:$arm,run:$run,verified:$verified,checks:{hidden:$hidden,scope:$scope,timeout:$timeout},cost_usd:$cost,wall_s:$wall,commit:$commit,base:$ref}
     + (if $turns != "" then {num_turns:($turns|tonumber)} else {} end)
     + (if $arm == "reference-self" then {parent_fails:$parent_fails} else {} end)
     + (if $arm == "aos-self" then {attempts:$attempts,decisions:$decisions,plan_cost:$plan_cost} else {} end)' >> "$out"
  echo "$id run $k: verified=$v hidden=$h_ok scope=$s_ok in_time=$t_ok cost=\$$cost wall=${wall}s"
  spent="$(awk -v a="$spent" -v b="$cost" 'BEGIN { printf "%.6f", a + b }')"
  runs=$((runs + 1))
  if [ "$v" = true ]; then verified_n=$((verified_n + 1)); fi
}

run_one() {
  case "$arm" in *-self) run_self_one "$@"; return ;; esac
  local id="$1" k="$2" fx dir allowed timeout_min start rc=0 cost="0" log turns="" attempts="[]" decisions='{"count":0,"cost":0}' plan_cost=0
  fx="$evals/fixtures/$id"
  dir="$tmp/$date_s-$arm-$id-$k"
  if [ -z "$rescore" ]; then
  rm -rf "$dir" "$dir.db"
  mkdir -p "$dir"
  rsync -a --exclude check --exclude prompt.md --exclude solution.patch --exclude target "$fx/" "$dir/"
  git -C "$dir" init -q
  git -C "$dir" add -A
  git -C "$dir" -c user.name=eval -c user.email=eval@localhost commit -qm base
  git -C "$dir" tag base
  fi
  allowed="$(jq -r --arg id "$id" '.tasks[] | select(.id==$id) | .allowed_paths[]' "$json")"
  timeout_min="$(jq -r '.defaults.timeout_min' "$json")"
  log="$dir.log"
  start=$(date +%s)
  case "$arm" in
    aos)
      [ -n "$rescore" ] || (cd "$root" && AOS_MAX_SPEND_USD="$cap" timeout "${timeout_min}m" target/debug/aos-cli solve "$(cat "$fx/prompt.md")" \
        --workdir "$dir" --planner-model claude-haiku-5-5 --db "$dir.db") > "$log" 2>&1 || rc=$?
      cost="$(grep -o 'total cost \$[0-9.]*' "$log" | tail -1 | sed 's/.*\$//' || true)"
      ;;
    baseline-opus)
      [ -n "$rescore" ] || (cd "$dir" && timeout "${timeout_min}m" claude --bare -p "$(cat "$fx/prompt.md")" --model claude-opus-5-5 \
        --output-format json --max-budget-usd "$cap" --permission-mode acceptEdits --permission-prompts none \
        --setting-sources project --allowedTools "$allowed_tools") > "$log" 2> "$log.err" || rc=$?
      cost="$(grep '^{' "$log" | tail -1 | jq -r '.total_cost_usd // 0' 2>/dev/null || echo 0)"
      turns="$(grep '^{' "$log" | tail -1 | jq -r '.num_turns // empty' 2>/dev/null || true)"
      ;;
    reference)
      [ -n "$rescore" ] || git -C "$dir" apply "$fx/solution.patch"
      ;;
  esac
  [ -n "$cost" ] || cost="0"
  local wall=$(( $(date +%s) - start ))
  if [ -n "$rescore" ]; then
    wall="$(jq -r --arg t "$id" --argjson k "$k" 'select(.task==$t and .run==$k) | .wall_s' "$rescore" | tail -1)"
    if jq -e --arg t "$id" --argjson k "$k" 'select(.task==$t and .run==$k) | .checks.timeout == false' "$rescore" >/dev/null 2>&1; then rc=124; fi
  fi
  local t_ok=true s_ok=false h_ok=false g_ok=false
  [ "$rc" -ne 124 ] || t_ok=false
  scope_ok "$dir" "$allowed" && s_ok=true
  git -C "$dir" reset -q
  bash "$fx/check/check.sh" "$dir" > "$dir.check.log" 2>&1 && h_ok=true
  g_ok=true
  : > "$dir.test.log"
  while IFS= read -r gc; do
    [ -z "$gc" ] && continue
    echo "\$ $gc" >> "$dir.test.log"
    (cd "$dir" && bash -c "$gc") >> "$dir.test.log" 2>&1 || g_ok=false
  done < <(jq -r '.defaults.gate[]' "$json")
  if [ "$arm" = "aos" ] && command -v sqlite3 >/dev/null 2>&1 && [ -f "$dir.db" ]; then
    attempts="$(sqlite3 "$dir.db" "select event from events where kind='attempt_recorded'" 2>/dev/null \
      | jq -sc 'map(.kind | {model, effort, passed, cost})' 2>/dev/null || echo '[]')"
    [ -n "$attempts" ] || attempts="[]"
    decisions="$(sqlite3 "$dir.db" "select event from events where kind='decided'" 2>/dev/null \
      | jq -sc '{count: length, cost: (map(.kind.cost) | add // 0)}' 2>/dev/null || echo '{"count":0,"cost":0}')"
    [ -n "$decisions" ] || decisions='{"count":0,"cost":0}'
    plan_cost="$(sqlite3 "$dir.db" "select event from events where kind='planned'" 2>/dev/null \
      | jq -s 'map(.kind.cost) | add // 0' 2>/dev/null || echo 0)"
    [ -n "$plan_cost" ] || plan_cost=0
  fi
  local v=false
  if $t_ok && $s_ok && $h_ok && $g_ok; then v=true; fi
  jq -nc --arg task "$id" --arg arm "$arm" --argjson run "$k" --argjson verified "$v" \
    --argjson hidden "$h_ok" --argjson gate "$g_ok" --argjson scope "$s_ok" --argjson timeout "$t_ok" \
    --argjson cost "$cost" --argjson wall "$wall" --arg commit "$commit" --arg turns "$turns" \
    --argjson attempts "$attempts" --argjson decisions "$decisions" --argjson plan_cost "$plan_cost" \
    '{task:$task,arm:$arm,run:$run,verified:$verified,checks:{hidden:$hidden,gate:$gate,scope:$scope,timeout:$timeout},cost_usd:$cost,wall_s:$wall,commit:$commit}
     + (if $turns != "" then {num_turns:($turns|tonumber)} else {} end)
     + (if $arm == "aos" then {attempts:$attempts,decisions:$decisions,plan_cost:$plan_cost} else {} end)' >> "$out"
  echo "$id run $k: verified=$v hidden=$h_ok gate=$g_ok scope=$s_ok in_time=$t_ok cost=\$$cost wall=${wall}s"
  spent="$(awk -v a="$spent" -v b="$cost" 'BEGIN { printf "%.6f", a + b }')"
  runs=$((runs + 1))
  if [ "$v" = true ]; then verified_n=$((verified_n + 1)); fi
}

if [ -n "$rescore" ]; then
  date_s="$(basename "$rescore" | cut -c1-10)"
  out="${rescore%.jsonl}-rescored.jsonl"
  rm -f "$out"
  while IFS=$'\t' read -r id k; do
    run_one "$id" "$k"
  done < <(jq -r '[.task, .run] | @tsv' "$rescore")
  echo "---"
  bash "$evals/summary.sh" "$out"
  exit 0
fi

stopped=0
for k in $(seq "$n"); do
  for id in "${task_ids[@]}"; do
    if awk -v s="$spent" -v c="$cap" -v b="$budget" 'BEGIN { exit !(s + c > b + 0.0000005) }'; then
      echo "budget \$$budget reached, stopping"
      stopped=1
      break 2
    fi
    run_one "$id" "$k"
  done
done

echo "---"
[ "$stopped" -eq 0 ] || echo "stopped early by budget"
[ -f "$out" ] && "$evals/summary.sh" "$out"
exit 0
