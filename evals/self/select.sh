#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
out="$root/evals/self/tasks.json"
max=3
default_set="T-0024,T-0035,T-0037,T-0038,T-0044,T-0049,T-0042,T-0043"

usage() {
  echo "usage: evals/self/select.sh [--max-complexity 3] [--default-set T-0024,T-0035,...] [--out evals/self/tasks.json]" >&2
  exit 2
}

while [ $# -gt 0 ]; do
  case "$1" in
    --max-complexity) max="$2"; shift 2 ;;
    --default-set) default_set="$2"; shift 2 ;;
    --out) out="$2"; shift 2 ;;
    *) usage ;;
  esac
done

cd "$root"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
: > "$tmp/rows"
declare -A seen=()

named_tests() {
  jq -r '.verify[]' <<< "$1" | grep -oE "grep -cE '[^']*: test\\\$'" | sed -E "s/^grep -cE '//; s/: test\\\$'\$//; s/^\\^//" \
    | sed -E 's/^\(([^()]*(\([^()]*\))?[^()]*)\)$/\1/' | tr '|' '\n' | sed -E 's/^\(//; s/\)$//; s/^[a-z_]+::tests::\(//; s/.*:://' | grep -E '^[a-z0-9_]+$' || true
}

while read -r c s; do
  id="${s%%:*}"
  [ -z "${seen[$id]:-}" ] || continue
  card="$(git show "${c}:tasks/$id.json" 2>/dev/null)" || continue
  jq -e --argjson m "$max" '.status == "done" and ((.verify // []) | length) > 0 and .complexity <= $m' <<< "$card" > /dev/null || continue
  seen[$id]=1
  p="$(git rev-parse "${c}^")"
  before="$(git show "${p}:tasks/$id.json" 2>/dev/null || printf '%s' "$card")"
  files="$(git diff --name-only "$p" "$c" | grep -vE '^(tasks|kb)/' | LC_ALL=C sort | jq -R . | jq -s .)"
  names="$(named_tests "$card")"
  mapfile -t paths < <(jq -r '.[]' <<< "$files")
  [ "${#paths[@]}" -gt 0 ] || paths=(crates)
  checked=false
  if [ -n "$names" ]; then
    checked=true
    absent=0
    while IFS= read -r n; do
      git grep -qE "fn $n\\b" "$c" -- "${paths[@]}" || checked=false
      git grep -qE "fn $n\\b" "$p" -- "${paths[@]}" || absent=$((absent + 1))
    done <<< "$names"
    [ "$absent" -gt 0 ] || checked=false
  fi
  jq -nc --arg id "$id" --arg c "$c" --arg p "$p" --argjson card "$card" --argjson before "$before" \
    --argjson files "$files" --argjson checked "$checked" --arg ds ",$default_set," '
    { id: $id, title: $card.title, complexity: $card.complexity, kind: $card.kind,
      crates: ([$files[] | select(startswith("crates/")) | split("/")[1]] | unique),
      commit: $c, parent: $p,
      verify: $card.verify, changed_files: $files,
      reference_checked: $checked,
      default: ($ds | contains("," + $id + ",")),
      card: ($before | .status = "todo" | .attempts = []) }' >> "$tmp/rows"
done < <(git log --reverse --format='%H %s' | grep -E '^[0-9a-f]+ T-[0-9]{4}:')

jq -s --argjson m "$max" '
  { version: 1, max_complexity: $m,
    default_set: ([.[] | select(.default) | .id] | sort),
    tasks: (sort_by(.id) | map(del(.default))) }' "$tmp/rows" > "$out"
echo "wrote $out: $(jq '.tasks | length' "$out") candidates, default set $(jq -c '.default_set' "$out")"
