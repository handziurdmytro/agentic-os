#!/usr/bin/env bash
# KB helpers (sourced). Frontmatter format is strict: the file starts with '---', one
# `key: value` per line, lists inline as `[a, b]`, closed by '---'.

# Entry files: every kb/**/*.md except INDEX.md, README.md, _templates/ and journal/.
kb_entries() {
  find "$ROOT/kb" -name '*.md' -not -path '*/_templates/*' -not -path '*/journal/*' \
    -not -path "$ROOT/kb/INDEX.md" -not -path "$ROOT/kb/README.md" | sort
}

# Prints "key<TAB>value" for each frontmatter line; exit 1 if there is no frontmatter block.
kb_frontmatter() {
  awk 'NR == 1 { if ($0 != "---") exit 1; next }
       $0 == "---" { closed = 1; exit 0 }
       { i = index($0, ":"); if (i == 0) { print "!malformed\t" $0; next }
         k = substr($0, 1, i - 1); v = substr($0, i + 1); sub(/^[ \t]+/, "", v); sub(/[ \t]+$/, "", v)
         if (v ~ /^".*"$/) v = substr(v, 2, length(v) - 2)
         print k "\t" v }
       END { if (!closed) exit 1 }' "$1"
}

kb_get() { kb_frontmatter "$1" 2>/dev/null | awk -F'\t' -v k="$2" '$1 == k { sub(/^[^\t]*\t/, ""); print; exit }'; }

# "[a, b]" -> one item per line
kb_list() { local v=${1#[}; v=${v%]}; tr ',' '\n' <<<"$v" | sed 's/^[[:space:]]*//; s/[[:space:]]*$//; s/^"//; s/"$//' | sed '/^$/d'; }
