# Track S2 — Rust ecosystem synthesis (pi orchestrator)

You are the orchestrator. Read-only. Write exactly one file: `research/rust-synthesis.md`.

Read: `research/nsh-ecosystem-audit.md`, `research/rust-core-audit.md`,
`research/rust-runtime-audit.md`, `research/rust-search-audit.md`, `docs/adr/0011-rust-core-crates.md`,
`docs/adr/0012-ecosystem-dependencies.md`, `docs/prd/030`, `040`, `050`, `060`, `070`, `090`, `100`,
and `docs/project-structure.md`.

Produce:
1. **Verdict** — which audit recommendations should land now, and which need a spike. One paragraph.
2. **Conflicts** — resolve with evidence:
   - nucleo-matcher MPL-2.0 (core audit recommends for palette; search audit says avoid).
   - fff-search grep vs `grep-searcher` (search audit wins?).
   - async-lsp unbounded channel / unchecked Content-Length (adopt with gates or own transport?).
   - wasmtime pin 50.0.4 vs audited 53.0.0-dev / extism.
   - nsh-perf-bench has no license (methodology only).
3. **Dependency matrix** — crate, version pin, license, role, verdict (depend/vendor/reference/avoid),
   owner, first benchmark/test. Include ropey, imara-diff, tree-sitter, tree-sitter-highlight,
   grep-searcher, grep-regex, regex, memchr, ignore, nucleo-matcher, async-lsp, lsp-types, tokio,
   wasmtime, wasmtime-wasi, rust-i18n, fff-search, gpui-fast.
4. **Doc changes** — what is already applied vs still missing/wrong in the current PRD/ADRs; exact
   `path:line` and replacement text for each.
5. **Top 10 remaining improvements** — ranked, each with why and a test/benchmark.
6. **M1 dependency plan** — exact Cargo.toml blocks per crate, in dependency order; call out what to
   postpone to M2/M4.

Rules: cite file:line; no invented numbers; no edits; no subagents. Aim 200–350 lines.
Print RUST_SYNTH_DONE when the file is written.
