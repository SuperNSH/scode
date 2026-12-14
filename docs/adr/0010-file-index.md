# ADR-0010 — File index and quick open on fff

- Status: Proposed
- Date: 2026-12-14

## Context

Quick open (Ctrl+P) needs a warm index and a watcher; workspace text search needs a streaming
engine (ADR-0011). Building ranking,
frecency, ignore handling and a persistent index is weeks of work; `fff` (MIT) already powers
opencode and nushell with a Rust core, LMDB frecency, notify-based watcher and grep engine.

## Decision

- `scode-index` wraps `fff-search` behind a `FileIndex` trait: `open`, `wait_ready`,
  `search_paths`, `watch`, `record_open`, `stats`,
  `reset_persistent`.
- Depend on **one** fff crate: `fff-search = { version = "=0.12.0", default-features = false,
  features = ["ripgrep"] }` (0.12.0 exposes no `gitoxide` feature; Git status is deferred).
  `fff-grep` is **not** used: fff-grep is slice-only; text
  search is `grep-searcher`/`grep-regex` in `scode-search` (ADR-0011). No `zlob`, no `libgit2`.
- **`FilePickerOptions`:** `enable_mmap_cache=false`, `enable_content_indexing=false`,
  `cache_budget=ContentCacheBudget::zero()` until benched, `mode=Neovim`, `follow_symlinks=false`,
  `watch=true`.
- **Never call** `fff_search::log::init_tracing` or `install_panic_hook`: that is the only path that
  registers its SIGSEGV handler and replaces our panic hook. Add a runtime self-test asserting the
  signal disposition and panic hook are unchanged after index init, plus a grep rule.
- LMDB is only frecency + query history (two small envs, ≤24 MiB on disk), **not** the file index.
  The index is in-memory with an optional rkyv snapshot; treat both as disposable caches with
  versioned directories and no migration promise.
- Enforce the 500k-file cap in the wrapper (fff has no file-count cap); single-instance is a
  precondition for sharing workspace state dirs.
- Structural search stays in `scode-search` (ast-grep). If fff fails, memory exceeds caps or the
  audit fails, `IgnoreIndex` (ignore walker) keeps quick open alive; text search is unaffected
  because it already uses `grep-searcher`.
- Benchmark before trusting vendor numbers: quick open p95 ≤ 50 ms at 100k files, index build ≤ 2 s
  warm, RSS overhead ≤ 80 MB at 200k files.

## Consequences

- Fast path to a polished quick open; less code to own.
- Native dependency (LMDB via heed, gix), local state, a release-candidate `notify` pin, and a 0.x
  API to wrap. The SIGSEGV handler is inert if never initialised, but that is a convention we test.
- If fff regresses, bloats, or the native audit fails, the trait boundary lets us swap engines
  without touching UI.
