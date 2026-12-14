# Track K — LSP, runtime and incremental-state cores

Read-only. Write exactly one file: `research/rust-runtime-audit.md`.

Repos: `references/rust-analyzer`, `references/async-lsp`, `references/lsp-types`,
`references/tower-lsp`, `references/wasmtime`, `references/extism`, `references/salsa`.

Job:
1. LSP client architecture: async-lsp vs tower-lsp vs rust-analyzer's own client. Transport,
   request correlation, cancellation, position encoding, document sync, testing. What should
   `scode-lsp` depend on vs implement?
2. rust-analyzer: lifecycle, debounce, cancellation, server supervision, memory, fixtures; patterns
   worth copying (no GPL issues — rust-analyzer is MIT/Apache).
3. wasmtime vs extism for extensions: component model, fuel/epoch, memory limits, cold start,
   embedding API, binary size, license; what scode-ext should use and how to measure S8.
4. salsa: is an incremental query engine worth it for scode's mirror/search/diagnostics, or is it
   overkill? Concrete criteria and cost.
5. Exact crates/versions/features for `scode-lsp` and `scode-ext`; avoid list.
6. Test/benchmark commands in each repo (no long runs).
7. ADR/PRD changes with exact text.

Rules: no edits; no subagents; cite file:line; label measurement vs claim. Aim 300–500 lines.
Print RUST_RUNTIME_DONE when finished.
