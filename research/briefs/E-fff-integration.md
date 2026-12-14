# Track E — fff integration audit (worker brief)

Read-only on `references/fff`. Write exactly one file: `research/fff-integration.md`. Do not edit code.

Inputs: `references/fff` (full source), `research/fff-analysis.md`, `docs/adr/0010-file-index.md`,
`docs/prd/090-workspace-io.md`, `docs/prd/100-performance.md`, `docs/project-structure.md`.

Job: decide exactly how scode should depend on fff.
1. Crate/package map: package names, versions, MSRV, license, published vs git-only.
2. Feature flags: default features (`ripgrep`, `libgit2`, …), what each pulls in, what to disable.
3. Signal handler: `crates/fff-core/src/log.rs` SIGSEGV handler — what it does, when installed,
   can it be feature-gated/disabled; effect on our single-process crash reporting.
4. LMDB/heed: schema, size, reset/migration, multi-process locking, failure modes.
5. API surface we need: FilePicker init, wait_for_scan, search paths, grep, watch, frecency,
   persistence; exact signatures and required feature combos.
6. Watcher semantics: debounce, ignore rules, overflow, rename handling.
7. Benchmarks: what fff's Criterion benches measure, how to run one, sample commands/results if
   cheap (do not run long builds; `cargo metadata`/`cargo tree` is fine).
8. Integration plan: exact Cargo.toml lines (path or version pin), wrapper trait shape, fallback,
   audit checklist, open questions.
9. Memory/performance claims vs implementation (what is actually resident at 100k/500k files).

Rules: cite file:line; label vendor claims; no subagents; no code changes. Aim 250–400 lines.
Print FFF_AUDIT_DONE when finished.
