---
id: aos-kb
type: module
title: aos-kb
summary: Parses kb/ markdown with strict frontmatter, serves BM25 search from an in-RAM tantivy index, and writes through propose then commit. Seam KnowledgeBase; impl DirKb.
tags: [module, kb]
related: [adr-0005-markdown-kb-tantivy, adr-0007-boxfuture-trait-seams, aos-context, aos-librarian]
sources: [crates/aos-kb/src/lib.rs, crates/aos-kb/src/parse.rs, crates/aos-kb/src/dir.rs, crates/aos-kb/tests/kb.rs, crates/aos-kb/Cargo.toml, scripts/kb-lint.sh, scripts/lib/kb.sh]
status: active
confidence: verified
last_verified: 2026-12-13@9ea2c26
---
# aos-kb

Seam: `KnowledgeBase` (search, get, list, propose, commit; all BoxFuture, dyn-compatible per ADR-0007)
in `crates/aos-kb/src/lib.rs`. Implementation: `DirKb` in `src/dir.rs`. Parser: `parse_entry` in
`src/parse.rs`. Status: M5 part A done (parser, index, propose/commit); the librarian writes lessons through propose/commit since M5 part D ([aos-librarian](aos-librarian.md)).

## Depends on
- aos-core: BoxFuture
- tantivy (default features off; RAM directory, no mmap, no compression), tempfile (atomic write)

## Parser (`parse_entry(path, text) -> Result<Entry>`)
- Accepts exactly what scripts/kb-lint.sh accepts per file: the whole real kb/ parses.
  Test: crates/aos-kb/tests/kb.rs::parses_every_real_kb_entry
- Frontmatter is the strict subset of kb/README.md: first line `---`, one `key: value` per line,
  inline lists, closing `---`. A line without `:` is malformed; surrounding double quotes on a value
  are stripped; the first duplicate key wins. No YAML crate is used, so none can drift from the awk reader.
  Tests: crates/aos-kb/tests/kb.rs::rejects_unclosed_frontmatter_and_malformed_line, crates/aos-kb/tests/kb.rs::accepts_a_valid_entry
- Unknown extra keys are ignored, as kb-lint ignores them.
  Test: crates/aos-kb/tests/kb.rs::ignores_unknown_frontmatter_keys
- Every problem is reported at once in `Error::Invalid { path, problems }`, not just the first.
  Test: crates/aos-kb/tests/kb.rs::rejects_bad_enums
- Rejected: missing or empty required key, bad type/status/confidence, summary over 200 chars,
  last_verified not `YYYY-MM-DD@sha`, id not kebab-case or not the lowercased file stem, list not inline,
  empty tags or sources, line count over the per-type limit (module/architecture 120, pattern 80, gotcha 30,
  adr/glossary 200), ADR without a valid `decision` or without a `ADR-NNNN-slug` file name.
  Tests: crates/aos-kb/tests/kb.rs::rejects_missing_field, crates/aos-kb/tests/kb.rs::rejects_long_summary, crates/aos-kb/tests/kb.rs::rejects_id_stem_mismatch_and_bad_date, crates/aos-kb/tests/kb.rs::rejects_line_limit_and_adr_rules
- Not checked by the parser (cross-file or filesystem, still only in kb-lint): related ids exist, source
  paths exist, relative links resolve. Duplicate ids are checked at open and propose.

## DirKb
- `DirKb::open(Vec<KbRoot { path, writable }>)` loads every `.md` under the roots except root-level
  INDEX.md and README.md and any `_templates/` or `journal/` directory (kb_entries in scripts/lib/kb.sh).
  An invalid entry or a duplicate id (`Error::DuplicateId`) fails the open. The index is rebuilt in RAM on
  every open and every commit; about 100 entries take well under a second.
  Test: crates/aos-kb/tests/kb.rs::parses_every_real_kb_entry
- Index fields: id (stored, exact), title (boost 3), summary (boost 2), tags (boost 2), body. Default tantivy
  tokenizer, no stemming. `search` returns hits sorted by descending score; scores compare only within one list.
  Tests: crates/aos-kb/tests/kb.rs::search_ranks_by_title_and_body
- A query that tantivy cannot parse falls back to its lowercased alphanumeric words as an OR term search;
  if that also fails or is empty the result is empty. Search never returns a parse error. `limit == 0` is empty.
  Test: crates/aos-kb/tests/kb.rs::garbage_query_does_not_fail
- `get(id)` returns a clone of the entry, `list()` the frontmatters sorted by id (inherent
  `get_entry`, `list_entries`, `search_hits`, `stage`, `commit_proposal` are the sync forms).

## Propose and commit
- `propose` validates with `parse_entry`, stages in memory, returns `prop-N`. Nothing touches disk or the
  index until `commit`.
  Test: crates/aos-kb/tests/kb.rs::propose_commit_writes_lint_clean_file_and_is_searchable
- Path resolution: absolute paths must lie under a root; a relative path may start with the root's directory
  name (`kb/modules/x.md` for root `/repo/kb`) or be relative to the root. The first writable root that
  matches wins. A path matching only read-only roots gives `Error::ReadOnlyRoot`; no match gives
  `Error::OutsideRoots`; `..`, non-`.md` and INDEX/README/_templates/journal paths give `NotAnEntryPath`.
  Test: crates/aos-kb/tests/kb.rs::read_only_root_and_bad_paths_are_refused
- The id must be unused, unless the entry already lives at the same path (an update). It is checked at
  propose and again at commit. Test: crates/aos-kb/tests/kb.rs::propose_can_update_same_path_but_not_steal_id
- `commit` writes a temp file in the target directory, fsyncs and renames it over the target, creates missing
  parent directories, then rebuilds the index. A proposal id is single-use (`UnknownProposal` after commit).
  Test: crates/aos-kb/tests/kb.rs::propose_commit_writes_lint_clean_file_and_is_searchable
- Invalid markdown is refused and nothing is written.
  Test: crates/aos-kb/tests/kb.rs::invalid_markdown_is_refused_and_nothing_is_written
- Staged proposals live only in the process; a restart drops them (unchecked).
- A commit changes the file under kb/ but not INDEX.md; regenerate it with scripts/kb-index.sh (unchecked).

## Decisions (cheap to reverse)
- 2026-12-13: frontmatter parsed by hand (about 100 lines), no serde_yaml: the format is a line-based subset
  and the unmaintained crate would accept YAML that kb-lint rejects.
- 2026-12-13: tantivy 0.27 with `default-features = false`: RAM directory only, so no mmap, lz4 or zstd.
  Cold build of tantivy and its tree adds about 30 s to a first `cargo check` with CARGO_BUILD_JOBS=2.
- 2026-12-13: the whole index is rebuilt on commit instead of updated in place; simpler and fast at this size.
- 2026-12-13: `Frontmatter` gained optional `decision` (ADRs); status and confidence stay strings validated by
  the parser. `Error::Unimplemented` was removed; `Error` stays `#[non_exhaustive]`.
- 2026-12-13: `KnowledgeBase` gained `get` and `list`; the only implementor is `DirKb`.
- 2026-12-13 (M5 part E): `DirKb::root_of(id)` returns the `KbRoot` an entry was loaded from (by path prefix), so `aos kb` and `GET /api/kb` can label entries `repo` or `learned` (test: crates/aos-kb/tests/kb.rs::root_of_names_the_root_an_entry_came_from).
