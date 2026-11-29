#!/usr/bin/env bash
# Deterministic part of /kb-audit: stale entries (a source changed after last_verified),
# duplicate titles, entries nothing links to. Prints findings; exit 0 always (it is a report).
set -uo pipefail
source "$(dirname "$0")/../.claude/hooks/lib.sh"
source "$ROOT/scripts/lib/kb.sh"
cd "$ROOT"
root_commit=$(git rev-list --max-parents=0 HEAD 2>/dev/null | tail -n 1)

echo "== stale (sources changed since last_verified)"
kb_entries | while IFS= read -r f; do
  lv=$(kb_get "$f" last_verified); sha=${lv#*@}
  [[ $sha =~ ^0+$ ]] && sha=$root_commit   # 0000000 = verified against the root commit's tree
  git cat-file -e "$sha^{commit}" 2>/dev/null || { echo "${f#"$ROOT"/}: last_verified sha '$sha' unknown"; continue; }
  paths=(); while IFS= read -r s; do p=${s%%::*}; [[ $p == */* || $p == *.* ]] && [[ ! $p =~ ^T-[0-9]{4}$ ]] && paths+=("$p"); done < <(kb_list "$(kb_get "$f" sources)")
  ((${#paths[@]})) || continue
  changed=$(git log --format=%h "$sha"..HEAD -- "${paths[@]}" 2>/dev/null | head -n 3 | paste -sd' ' -)
  dirty=$(git status --porcelain -- "${paths[@]}" 2>/dev/null | head -n 3 | cut -c4- | paste -sd' ' -)
  [[ -n $changed || -n $dirty ]] && echo "${f#"$ROOT"/}: sources changed (commits: ${changed:-none}; uncommitted: ${dirty:-none})"
done
echo "== duplicate titles"
kb_entries | while IFS= read -r f; do printf '%s\t%s\n' "$(kb_get "$f" title | tr '[:upper:]' '[:lower:]')" "${f#"$ROOT"/}"; done | sort | awk -F'\t' '$1 == prev { print pf " <-> " $2 } { prev = $1; pf = $2 }'
echo "== unreferenced (no 'related' or INDEX-external link points at them; informational)"
all_related=$(kb_entries | while IFS= read -r f; do kb_list "$(kb_get "$f" related)"; done | sort -u)
kb_entries | while IFS= read -r f; do id=$(kb_get "$f" id); grep -qxF "$id" <<<"$all_related" || echo "$id"; done
echo "== broken links / lint"
scripts/kb-lint.sh | grep -v '^kb-lint: OK' || true
