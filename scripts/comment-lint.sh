#!/usr/bin/env bash
set -euo pipefail

usage() {
  echo "usage: scripts/comment-lint.sh [PATH...] | --same-code PATH..." >&2
  exit 2
}

cd "$(git rev-parse --show-toplevel)"

mode=lint
if [[ ${1:-} == --same-code ]]; then
  mode=same
  shift
  [[ $# -gt 0 ]] || usage
fi
for a in "$@"; do
  [[ $a != -* ]] || usage
  [[ -e $a ]] || usage
done
if [[ $# -eq 0 ]]; then
  set -- crates
fi
paths=()
for a in "$@"; do
  a=${a#./}
  while [[ $a == */ ]]; do
    a=${a%/}
  done
  paths+=("${a:-.}")
done

scan() {
  { rg -n --no-heading -H --pcre2 -g '*.rs' -e "$1" -- "${paths[@]}" || true; } |
    sed -E "s/^([^:]+:[0-9]+):.*/\\1: $2/"
}

normalize() {
  { grep -vE '^[[:space:]]*//' || true; } | tr -d '[:space:]'
}

under_paths() {
  local p
  for p in "${paths[@]}"; do
    if [[ $p == . || $1 == "$p" || $1 == "$p"/* ]]; then
      return 0
    fi
  done
  return 1
}

same_code() {
  local f cands untracked old new
  mapfile -t cands < <({ git diff --no-renames --name-only HEAD; git ls-files --others --exclude-standard; } | sort -u)
  mapfile -t untracked < <(git ls-files --others --exclude-standard)
  for f in "${cands[@]}"; do
    [[ $f == *.rs ]] || continue
    under_paths "$f" || continue
    if printf '%s\n' "${untracked[@]}" | grep -qxF -- "$f"; then
      echo "$f: untracked file"
    elif ! git cat-file -e "HEAD:$f" 2>/dev/null; then
      echo "$f: added file"
    elif [[ ! -f $f ]]; then
      echo "$f: deleted file"
    else
      old=$(git show "HEAD:$f" | normalize)
      new=$(normalize <"$f")
      if [[ $old != "$new" ]]; then
        echo "$f: code changed"
      fi
    fi
  done
}

if [[ $mode == same ]]; then
  out=$(same_code)
else
  out=$({
    scan '^\s*//' R1
    scan '^(?!\s*//).*\S\s+//(\s|$)' R2
    scan '^\s*/\*' R3
    scan '^\s*#!?\[doc\b' R4
  })
fi

if [[ -n $out ]]; then
  echo "$out"
  exit 1
fi
exit 0
