# fff — analysis for scode

| | |
|---|---|
| Status | Research input (not a spec) |
| Source | https://github.com/dmtrKovalenko/fff @ `references/fff` (shallow clone, 2026-12-14) |
| License | MIT (verified `LICENSE`) |
| Verdict | **Adopt as the file-index / quick-open engine and default workspace text search; keep behind `scode-index` trait** |

## What it is

A Rust file-search toolkit for long-running processes: directory index built in a background
thread, live watcher, frecency ranking (LMDB), typo-resistant fuzzy path matching
(`neo_frizbee`), and a grep engine. Ships as `fff-search` (Rust), `fff-grep`, a C library, a
Node/Bun SDK, an MCP server and a Neovim plugin. Powers file search in opencode and nushell.

## Workspace layout

| Crate | Role |
|---|---|
| `fff-search` (`fff-search`) | `FilePicker`, scan, watcher, fuzzy search, frecency, query tracker, git status |
| `fff-grep` | Literal/regex/fuzzy content search, line/context handling |
| `fff-query-parser` | Query constraints (`path:`, globs, definitions) |
| `fff-mcp`, `fff-nvim`, `fff-c`, `fff-python` | Bindings/frontends |

Key dependencies: `heed` (LMDB), `neo_frizbee`, `ignore`, `notify-debouncer-full`, `memmap2`,
`mimalloc`, `rayon`, `zlob` (optional SIMD glob, needs Zig 0.16).

## API shape (Rust)

- `SharedFilePicker` / `SharedFrecency` / `SharedQueryTracker`: `Arc<RwLock<Option<T>>>` wrappers,
  thread-safe, with `wait_for_scan(timeout)`.
- `FilePicker::new_with_shared_state(options)` spawns background scan + watcher.
- Search: parse query with `QueryParser`, then fuzzy file search returning sorted matches.
- Persisted index: open a saved directory index (LMDB) and reuse across sessions.
- Watcher subscriptions: glob, exact path, directory subtree, normalized batches.
- Grep: regex/literal/fuzzy modes, constraints, pagination, definitions-only.

## Performance claims (to re-measure, not to trust)

- "10–100× faster glob matching than Bun/Node"; "10× faster than fzf for file names";
  "20–50× faster" than CLI search in a long-running process (crate docs/README).
- 500k-file Chromium checkout: warm query "sub-10 ms" vs 3–9 s per ripgrep spawn (README FAQ);
  startup/indexing excluded.
- Index keeps file list + caches resident; higher idle memory than spawning `rg` per search.
- CI enforces ±10% perf drift on Criterion benches.

These are vendor claims with partially disclosed method. Our benchmark plan must reproduce them on
our fixtures before adopting budgets.

## Integration assessment

**Fits:**
- MIT; pure Rust core with optional C dependencies already common in desktop apps (LMDB).
- Exactly our quick-open job: persistent index + watcher + frecency, which is more than we would
  build for v1.
- `fff-grep` gives workspace literal/regex search without spawning a process per query, matching
  our "no child process per search" preference (RSCode spawns ripgrep; Lapce/Zed search in-process).
- Independent crate boundaries; benchmarkable alone; no NSH dependency.

**Costs/risks:**
- LMDB adds a native dependency and a data file per workspace; need migration/GC policy.
- `fff-search` installs a process-wide SIGSEGV handler on Unix and enables `libgit2` by default;
  audit both in the M1 integration spike (synthesis N1/Q4).
- Frecency is a feature (ranking) and a privacy/local-state concern; store under app data, allow reset.
- The `zlob` fast path needs Zig; ship without it first, measure.
- Its definition/content heuristics are agent-oriented; we only need file search + grep, so wrap a
  narrow API and pin the version.
- API churn: 0.x versions (0.11/0.12); vendor behind our trait and pin exact versions.
- Memory: resident index at 500k files; must fit the 150 MB idle budget after index; measure and
  cap indexed files (500k default in v1, configurable; measure RSS at 200k and 500k).

## Proposed scode wrapper

```rust
pub trait FileIndex: Send + Sync {
    fn open(root: &Path, opts: IndexOptions) -> Result<Self>;
    fn search_paths(&self, query: &str, limit: usize) -> Vec<PathMatch>;
    fn search_text(&self, query: &TextQuery, sink: &mut dyn TextSink) -> Result<()>;
    fn watch(&self) -> Receiver<IndexEvent>;
    fn stats(&self) -> IndexStats;
}
```

- `FffIndex` (default) wraps `fff-search`/`fff-grep`; `IgnoreIndex` (fallback) uses `ignore` +
  `grep-searcher` and no persistent state.
- Structural search stays in `scode-search` with `ast-grep-core`; fff handles paths/text only.
- Benchmark gate: quick open p95 ≤ 50 ms at 100k files warm (matches 010 F-04 / 090 §4), index
  build ≤ 2 s for 100k files on reference hardware, RSS overhead ≤ 80 MB at 200k files. The v1
  index cap is 500k files (090 §4); the 200k RSS probe is a checkpoint, not the cap.

## Open questions

1. Do we need fff's LMDB frecency, or can we keep ranking in memory and persist a small JSON?
   (Privacy + disk footprint.)
2. Does `fff-grep` support streaming cancellation at 10 ms granularity, or only per-file?
3. Index build on network filesystems and huge monorepos; ignore rules parity with `.gitignore`.
4. Can we cap memory without losing quick-open quality (e.g. paths only, no content index)?
5. Exact fff-search version to pin; check its MSRV against our toolchain.
