# Track H3 — verification of the Rust ecosystem wave

Read-only. Write exactly one file: `research/final-check-3.md`.

Check only these, against current docs:
1. ADR-0011/0012 exist, are linked from `docs/README.md`, and match the four audits
   (`nsh-ecosystem-audit`, `rust-core-audit`, `rust-runtime-audit`, `rust-search-audit`).
2. `docs/prd/090-workspace-io.md` and `docs/adr/0010-file-index.md` no longer route text search
   through `fff-search`; `FileIndex` has no `search_text`; `grep-searcher`/`grep-regex` pins exist.
3. `docs/prd/030-architecture.md` and `docs/project-structure.md` dependency tables match the pins
   in ADR-0011 (ropey, imara-diff, tree-sitter, grep-searcher, async-lsp, wasmtime, rust-i18n).
4. `docs/prd/040-editor-substrate.md` `onCompletionAccept` does not re-apply `textEdit`.
5. `docs/prd/060-lsp.md` + ADR-0004 have async-lsp/lsp-types 0.95.1, 64 MiB cap, bounded queue,
   outgoing cancel, and a fallback.
6. `docs/prd/070-extensions.md` + ADR-0005 use wasmtime directly, no extism, empty WASI.
7. `docs/adr/0009-desktop-backend.md` cites the nsh-perf-bench native-vs-GPUI numbers and the
   gpui-fast 0.1.22/0.1.23 mismatch; `100` does not quote unlicensed code.
8. Any remaining contradiction introduced by these edits, broken link, or stale statement.

Write APPLIED/STILL BROKEN per item and a final `READY` or `BLOCKED: <item>`. Max 60 lines.
No subagents, no edits. Print CHECK3_DONE.
