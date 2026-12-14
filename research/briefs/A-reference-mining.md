# Track A — reference mining (worker brief)

You are a research worker. Read-only. Write exactly one file: `research/reference-mining.md`. Do not edit code.

## Inputs (shallow clones, already present)
- `references/rscode` — VS Code 1.150 ported to Rust + GPUI, extensions on Bun. Read ARCHITECTURE.md, docs/, port/.
- `references/lapce` — Rust editor, Floem UI, WASI plugins.
- `references/zed` — Rust editor, GPUI, 239 crates. Inspect rope, text, language, editor, lsp, project, extension_host.
- `references/vscode` — TypeScript reference. Inspect editor buffer, workbench/api, extension host.
- `references/ast-grep` — Rust structural search. Inspect crates/core API, language, matcher, tree-sitter integration.

## Questions to answer with file paths and code evidence
1. Text buffer: which data structure, chunk size, indexing (bytes/UTF-16), edit API, undo model, multi-cursor/selection model. Measure or quote limits.
2. Incremental parsing: tree-sitter integration, injection/embedded languages, invalidation and highlight range strategy, token caching.
3. LSP: client lifecycle, transport, request correlation/cancellation, document sync (incremental), diagnostics debounce, multi-server routing.
4. Extensions: process/WASM model, RPC boundary, API surface, startup cost, failure isolation, what extensions can touch.
5. Rendering: element/text pipeline, damage/redraw strategy, virtualization, font handling, IME, accessibility.
6. Workspace/FS: watcher, file model, search (ripgrep), config layering, save/conflict handling.
7. Performance tactics that transfer to a small IDE, and traps to avoid (complexity, unsafe, GC, locking).
8. License of each project (SPDX) and what code could be reused safely vs only learned from.

## Output structure (aim 500–800 lines)
1. Executive summary: 12 bullets, each with evidence.
2. Per-project sections: architecture, key crates/files table, performance tactics, weaknesses.
3. Cross-project comparison matrix.
4. Borrow list ranked by value/effort (library vs pattern vs inspiration).
5. Anti-patterns and failure stories found in docs/issues.
6. Exact file path appendix for every claim.

## Quality bar
- Verify by reading files; no guessing from names. Use rg/sed/git log.
- Distinguish "we can depend on this crate" from "we can copy this code" (license).
- If something is unknown, write UNKNOWN and the file you would read next.

