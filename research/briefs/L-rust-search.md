# Track L — search, index and perf harness cores

Read-only. Write exactly one file: `research/rust-search-audit.md`.

Repos: `references/ripgrep`, `references/memchr`, `references/regex`, `references/nucleo`,
`references/nsh-perf-bench`, plus `references/fff` (already audited; cross-check only).

Job:
1. Workspace search: ripgrep internals (`grep-searcher`, `grep-regex`, `ignore` walker), streaming,
   cancellation, memory-mapped vs read; what to reuse directly vs fff-search.
2. Regex engine choice for in-file/workspace search: Rust regex vs regex-automata vs fancy-regex;
   `regex-cursor` for ropes; sizes/limits.
3. Fuzzy matching: nucleo vs fff frizbee, API and perf; quick-open ranking design.
4. Index: ignore/globset, symlinks, gitignore precedence; how ripgrep and fff differ; bugs to avoid.
5. Perf harnesses: what `nsh-perf-bench` and ripgrep's bench suite measure; what scode's harness
   should copy (fixtures, statistics, CI gates).
6. Exact crates/versions/features for `scode-search`/`scode-index`; avoid list.
7. ADR/PRD changes with exact text.

Rules: no edits; no subagents; cite file:line; label measurement vs claim. Aim 250–450 lines.
Print RUST_SEARCH_DONE when finished.
