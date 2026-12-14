# Track J — text, syntax and diff cores

Read-only. Write exactly one file: `research/rust-core-audit.md`.

Repos: `references/ropey`, `references/crop`, `references/xi-editor`, `references/helix`,
`references/nucleo`, `references/tree-sitter`, `references/rowan`, `references/imara-diff`,
`references/similar`, `references/vscode-textbuffer`.

Job: decide what scode should depend on, vendor, or only learn from.
1. Text storage: ropey vs crop vs xi-rope vs helix's buffer vs VS Code piece tree. API, chunking,
   line/UTF-16 indexes, edit cost, memory, maintenance, license. Note: scode does not own the
   Editor buffer (NSH does), so focus on what `scode-doc`/LSP/search need: diff, line index, UTF-16
   conversion, snapshots.
2. Diff: `imara-diff` (already in nsh-base) vs `similar`; API, performance, licenses, behavior on
   large edits; exact crate version/features.
3. Incremental syntax: tree-sitter versions/ABI, `tree-sitter-highlight`, Helix's tree-house; rowan
   as an alternative CST; what scode-syntax should reuse.
4. Fuzzy matching for quick open: nucleo vs fff's frizbee; when to use nucleo directly.
5. Crates to add to `scode-doc`, `scode-syntax`, `scode-search`: name, version, license, features,
   why; and crates to avoid.
6. Benchmark evidence found in each repo; commands to reproduce (do not run long builds).
7. ADR/PRD changes with exact text.

Rules: no edits; no subagents; cite file:line; no invented numbers. Aim 300–500 lines.
Print RUST_CORE_DONE when finished.
