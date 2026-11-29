#!/usr/bin/env bash
# PostToolUse on Edit|Write|MultiEdit: rustfmt the file if it is a .rs file.
set -uo pipefail
source "$(dirname "$0")/lib.sh"

input=$(cat)
file=$(jq -r '.tool_input.file_path // empty' <<<"$input" 2>/dev/null)
[[ $file == *.rs ]] || exit 0
[[ $file == /* ]] || file="$ROOT/$file"
[[ -f $file ]] || exit 0

if ! out=$(cd "$ROOT" && rustfmt --edition 2024 -- "$file" 2>&1); then
  echo "rustfmt failed on $(aos_rel "$file") (the edit is kept; fix the syntax):" >&2
  printf '%s\n' "$out" | tail -n 30 >&2
  exit 2
fi
exit 0
