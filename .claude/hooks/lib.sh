#!/usr/bin/env bash
# Shared helpers for AOS hooks and scripts. Source it; do not execute it.
# Scope globs are matched with bash [[ $path == $glob ]]: `*` also matches `/`, so `a/**` and
# `a/*` both cover everything under a/. Paths are relative to the repo root.

aos_root() {
  if [[ -n ${CLAUDE_PROJECT_DIR:-} ]]; then
    printf '%s\n' "$CLAUDE_PROJECT_DIR"
  else
    git rev-parse --show-toplevel 2>/dev/null || pwd
  fi
}

ROOT="$(aos_root)"

# Prints the active card id, or returns 1 when no card is active.
aos_active_task() {
  local f="$ROOT/.aos/active-task"
  [[ -s $f ]] || return 1
  tr -d '[:space:]' <"$f"
}

aos_card_path() { printf '%s\n' "$ROOT/tasks/$1.json"; }

# Repo-relative, normalised path ("../..." when outside the repo).
aos_rel() {
  local p=$1
  [[ $p == /* ]] || p="$ROOT/$p"
  realpath -m --relative-to="$ROOT" -- "$p"
}

aos_allowed_globs() {
  jq -r '.scope.write[]' "$1"
  printf '%s\n' 'tasks/**' 'kb/**'
}

# aos_in_scope <repo-relative path> <card file>
aos_in_scope() {
  local rel=$1 card=$2 g
  [[ $rel == ../* || $rel == .. ]] && return 1
  while IFS= read -r g; do
    [[ -z $g ]] && continue
    # shellcheck disable=SC2053  # unquoted on purpose: glob match
    if [[ $rel == $g ]]; then return 0; fi
  done < <(aos_allowed_globs "$card")
  return 1
}

# Snapshot of dirty files: "<path>\t<blob hash or DELETED>", one per line, sorted.
aos_dirty_snapshot() {
  local line path
  git -C "$ROOT" status --porcelain=v1 -uall 2>/dev/null | while IFS= read -r line; do
    path=${line:3}
    [[ $path == *' -> '* ]] && path=${path##* -> }
    path=${path#\"}; path=${path%\"}
    if [[ -f "$ROOT/$path" ]]; then
      printf '%s\t%s\n' "$path" "$(git -C "$ROOT" hash-object -- "$path")"
    else
      printf '%s\t%s\n' "$path" DELETED
    fi
  done | sort
}
