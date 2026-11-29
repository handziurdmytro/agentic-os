#!/usr/bin/env bash
# Lints kb/: frontmatter keys and values, size limits, unique ids, related ids, source paths,
# relative links, journal/routing formats. Exit 1 with one line per problem.
set -uo pipefail
source "$(dirname "$0")/../.claude/hooks/lib.sh"
source "$ROOT/scripts/lib/kb.sh"
cd "$ROOT"

errors=0
err() { echo "kb-lint: $*"; errors=$((errors + 1)); }
REQUIRED=(id type title summary tags related sources status confidence last_verified)

declare -A IDS=()
mapfile -t FILES < <(kb_entries)
for f in "${FILES[@]}"; do
  id=$(kb_get "$f" id); [[ -n $id ]] && IDS[$id]=${IDS[$id]:-}"${f#"$ROOT"/} "
done

for f in "${FILES[@]}"; do
  rel=${f#"$ROOT"/}
  if ! fm=$(kb_frontmatter "$f"); then err "$rel: missing or unclosed frontmatter"; continue; fi
  grep -q $'^!malformed\t' <<<"$fm" && err "$rel: malformed frontmatter line: $(grep $'^!malformed' <<<"$fm" | head -1 | cut -f2)"
  for k in "${REQUIRED[@]}"; do
    grep -q "^$k"$'\t'"." <<<"$fm" || err "$rel: missing or empty '$k'"
  done
  id=$(kb_get "$f" id); type=$(kb_get "$f" type); status=$(kb_get "$f" status)
  summary=$(kb_get "$f" summary); conf=$(kb_get "$f" confidence); lv=$(kb_get "$f" last_verified)
  [[ $id =~ ^[a-z0-9][a-z0-9-]*$ ]] || err "$rel: id '$id' is not kebab-case"
  stem=$(basename "$f" .md); [[ ${stem,,} == "$id" ]] || err "$rel: id '$id' must equal the lowercased file name '${stem,,}'"
  [[ $(wc -w <<<"${IDS[$id]:-}") -le 1 ]] || err "$rel: duplicate id '$id' (${IDS[$id]})"
  [[ $type =~ ^(adr|module|pattern|gotcha|architecture|glossary)$ ]] || err "$rel: bad type '$type'"
  [[ $status =~ ^(draft|active|deprecated|superseded)$ ]] || err "$rel: bad status '$status'"
  [[ $conf =~ ^(verified|inferred)$ ]] || err "$rel: bad confidence '$conf'"
  [[ $lv =~ ^[0-9]{4}-[0-9]{2}-[0-9]{2}@[0-9a-f]{7,40}$ ]] || err "$rel: last_verified '$lv' must be YYYY-MM-DD@short-sha"
  ((${#summary} <= 200)) || err "$rel: summary is ${#summary} chars (max 200)"
  for k in tags related sources; do
    v=$(kb_get "$f" "$k"); [[ $v == \[*\] ]] || err "$rel: '$k' must be an inline list [a, b]"
  done
  [[ $(kb_get "$f" tags) != "[]" ]] || err "$rel: tags must not be empty"
  [[ $(kb_get "$f" sources) != "[]" ]] || err "$rel: sources must not be empty"
  while IFS= read -r r; do [[ -n ${IDS[$r]:-} ]] || err "$rel: related id '$r' does not exist"; done < <(kb_list "$(kb_get "$f" related)")
  while IFS= read -r s; do
    p=${s%%::*}
    # card ids, commit shas, URLs and free-form labels are not checked; paths are.
    [[ $p =~ ^T-[0-9]{4}$ || $p =~ ^[0-9a-f]{7,40}$ || $p == http* || $p != */* && $p != *.* ]] && continue
    compgen -G "$ROOT/$p" >/dev/null || err "$rel: source path '$p' does not exist"
  done < <(kb_list "$(kb_get "$f" sources)")
  if [[ $type == adr ]]; then
    d=$(kb_get "$f" decision)
    [[ $d =~ ^(proposed|accepted|rejected|superseded)$ ]] || err "$rel: adr needs 'decision: proposed|accepted|rejected|superseded'"
    [[ $stem =~ ^ADR-[0-9]{4}-[a-z0-9-]+$ ]] || err "$rel: adr file name must be ADR-NNNN-<slug>.md"
  fi
  lines=$(wc -l <"$f")
  case $type in
    module|architecture) max=120 ;; pattern) max=80 ;; gotcha) max=30 ;; *) max=200 ;;
  esac
  ((lines <= max)) || err "$rel: $lines lines (max $max for $type)"
  dir=$(dirname "$f")
  while IFS= read -r link; do
    target=${link%%#*}; [[ -z $target ]] && continue
    [[ -e $dir/$target ]] || err "$rel: broken link '$link'"
  done < <(grep -oE '\]\([^)[:space:]]+\)' "$f" | sed -E 's/^\]\(//; s/\)$//' | grep -vE '^(https?:|mailto:|#)' || true)
done

for j in kb/journal/*.md; do
  [[ -e $j ]] || continue
  [[ $(basename "$j") =~ ^[0-9]{4}-[0-9]{2}\.md$ ]] || err "$j: journal files are named YYYY-MM.md"
done
if [[ -f kb/routing/log.jsonl ]]; then
  n=0
  while IFS= read -r line; do
    n=$((n + 1)); [[ -z $line ]] && continue
    jq -e 'type == "object" and (["id","kind","complexity","tier","effort","advisor","result","attempts","cost_usd"] - keys | length == 0)' <<<"$line" >/dev/null 2>&1 \
      || err "kb/routing/log.jsonl:$n: needs id, kind, complexity, tier, effort, advisor, result, attempts, cost_usd"
  done <kb/routing/log.jsonl
fi

((errors == 0)) || { echo "kb-lint: $errors problem(s)"; exit 1; }
echo "kb-lint: OK (${#FILES[@]} entries)"
