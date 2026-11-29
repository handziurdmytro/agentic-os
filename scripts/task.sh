#!/usr/bin/env bash
# Task card tool. Usage:
#   task.sh status                         list cards
#   task.sh validate [T-NNNN...]           validate cards (schema rules, ids, deps, cycles)
#   task.sh order                          execution waves (cards in one wave may run in parallel)
#   task.sh conflicts                      scope.write overlaps between cards that may run in parallel
#   task.sh start T-NNNN                   status=in_progress, set .aos/active-task, snapshot dirty files
#   task.sh set-status T-NNNN <status>     change status
#   task.sh attempt T-NNNN <tier> <effort> <advisor:true|false> <pass|fail|blocked> <reason> [report]
#   task.sh done T-NNNN                    status=done, clear the active task
#   task.sh clear                          clear the active task without changing the card
set -euo pipefail
source "$(dirname "$0")/../.claude/hooks/lib.sh"
cd "$ROOT"
RULES="$ROOT/scripts/lib/card.jq"
TASKS="$ROOT/tasks"

die() { echo "task.sh: $*" >&2; exit 1; }
card_file() { [[ $1 =~ ^T-[0-9]{4}$ ]] || die "bad id '$1'"; local f="$TASKS/$1.json"; [[ -f $f ]] || die "no card $f"; printf '%s\n' "$f"; }
all_cards() { compgen -G "$TASKS/T-[0-9][0-9][0-9][0-9].json" | sort || true; }
graph() { local files; mapfile -t files < <(all_cards); ((${#files[@]})) || { echo '{}'; return; }; jq -s '(map({(.id): .deps}) | add) as $g | $g | map_values(map(select(. as $d | $g | has($d))))' "${files[@]}"; }
update() { local f=$1; shift; local tmp; tmp=$(mktemp); jq "$@" "$f" >"$tmp" && mv "$tmp" "$f"; }

cmd_validate() {
  local files=() bad=0 f id errs
  if (($#)); then for id in "$@"; do files+=("$(card_file "$id")"); done; else mapfile -t files < <(all_cards); fi
  ((${#files[@]})) || { echo "no cards"; return 0; }
  local ids; ids=$(all_cards | xargs -rn1 basename | sed 's/\.json$//')
  for f in "${files[@]}"; do
    if ! jq empty "$f" 2>/dev/null; then echo "$(basename "$f"): invalid JSON"; bad=1; continue; fi
    errs=$(jq -r --arg file "$(basename "$f" .json)" --arg ids "$ids" "include \"card\"; card_errors
      + (if .id != \$file then [\"id \(.id) does not match file name \(\$file)\"] else [] end)
      + [(.deps // [])[] | select(IN(\$ids | split(\"\n\")[]) | not) | \"unknown dep: \(.)\"]
      | .[]" -L "$ROOT/scripts/lib" "$f")
    if [[ -n $errs ]]; then printf '%s\n' "$errs" | sed "s/^/$(basename "$f"): /"; bad=1; fi
  done
  local cyc; cyc=$(graph | jq -r -L "$ROOT/scripts/lib" 'include "card"; cyclic | .[]')
  if [[ -n $cyc ]]; then echo "dependency cycle among: $(paste -sd' ' <<<"$cyc")"; bad=1; fi
  ((bad)) && return 1
  echo "OK: ${#files[@]} card(s) valid"
}

cmd_status() {
  local files; mapfile -t files < <(all_cards)
  ((${#files[@]})) || { echo "no cards"; return 0; }
  local active; active=$(aos_active_task || true)
  jq -rs --arg a "$active" '.[] | [(if .id == $a then "*" else " " end) + .id, .status, "\(.tier)/\(.effort)\(if .advisor then "+adv" else "" end)", "c\(.complexity)", (.deps | join(",") | if . == "" then "-" else . end), .title] | @tsv' "${files[@]}" | column -t -s $'\t'
}

cmd_order() {
  graph | jq -r -L "$ROOT/scripts/lib" 'include "card"; waves | to_entries[] | "wave \(.key + 1): \(.value | join(" "))"'
}

cmd_conflicts() {
  local files; mapfile -t files < <(all_cards)
  ((${#files[@]} > 1)) || { echo "OK: no conflicts"; return 0; }
  local out
  out=$(jq -rs -L "$ROOT/scripts/lib" 'include "card";
    (map({(.id): .deps}) | add) as $g
    | [ .[] | select(.status != "done") ] as $c
    | [ range(0; $c | length) as $i | range($i + 1; $c | length) as $j
        | $c[$i] as $a | $c[$j] as $b
        | select((ancestors($g; $a.id) | index($b.id) | not) and (ancestors($g; $b.id) | index($a.id) | not))
        | [ $a.scope.write[] as $x | $b.scope.write[] as $y | select(overlaps($x; $y)) | "\($a.id) \($x)  <->  \($b.id) \($y)" ] | .[] ]
    | .[]' "${files[@]}")
  if [[ -n $out ]]; then echo "write-scope overlaps between cards that may run in parallel:"; printf '  %s\n' "$out"; return 1; fi
  echo "OK: no conflicts"
}

cmd_start() {
  local id=${1:?id}; local f; f=$(card_file "$id")
  cmd_validate "$id" >/dev/null || { cmd_validate "$id"; die "card invalid"; }
  local cur; cur=$(aos_active_task || true)
  [[ -z $cur || $cur == "$id" ]] || die "another card is active: $cur (task.sh clear)"
  local undone; undone=$(jq -r '.deps[]' "$f" | while read -r d; do [[ $(jq -r .status "$TASKS/$d.json") == done ]] || echo "$d"; done)
  [[ -z $undone ]] || die "deps not done: $(paste -sd' ' <<<"$undone")"
  mkdir -p "$ROOT/.aos"
  aos_dirty_snapshot >"$ROOT/.aos/baseline-$id"
  printf '%s\n' "$id" >"$ROOT/.aos/active-task"
  rm -f "$ROOT/.aos/stop-blocks-$id"
  update "$f" '.status = "in_progress"'
  echo "active: $id"
}

cmd_set_status() {
  local id=${1:?id} st=${2:?status}; local f; f=$(card_file "$id")
  [[ $st =~ ^(todo|in_progress|review|done|blocked)$ ]] || die "bad status $st"
  update "$f" --arg s "$st" '.status = $s'
  echo "$id: $st"
}

cmd_attempt() {
  local id=${1:?id} tier=${2:?tier} effort=${3:?effort} adv=${4:?advisor} res=${5:?result} reason=${6:?reason} report=${7:-}
  local f; f=$(card_file "$id")
  update "$f" --arg t "$tier" --arg e "$effort" --argjson a "$adv" --arg r "$res" --arg why "$reason" --arg rep "$report" --arg d "$(date -u +%F)" \
    '.attempts += [{n: (.attempts | length + 1), tier: $t, effort: $e, advisor: $a, result: $r, reason: $why, date: $d} + (if $rep == "" then {} else {report: $rep} end)]'
  cmd_validate "$id" >/dev/null || { cmd_validate "$id"; die "attempt made the card invalid"; }
  echo "$id: attempt $(jq '.attempts | length' "$f") recorded ($res)"
}

cmd_clear() { rm -f "$ROOT/.aos/active-task"; echo "no active task"; }

cmd_done() {
  local id=${1:?id}; local f; f=$(card_file "$id")
  update "$f" '.status = "done"'
  rm -f "$ROOT/.aos/active-task" "$ROOT/.aos/baseline-$id" "$ROOT/.aos/stop-blocks-$id"
  echo "$id: done"
}

sub=${1:-status}; shift || true
case $sub in
  status) cmd_status ;;
  validate) cmd_validate "$@" ;;
  order) cmd_order ;;
  conflicts) cmd_conflicts ;;
  start) cmd_start "$@" ;;
  set-status) cmd_set_status "$@" ;;
  attempt) cmd_attempt "$@" ;;
  done) cmd_done "$@" ;;
  clear) cmd_clear ;;
  *) sed -n '2,12p' "$0"; exit 2 ;;
esac
