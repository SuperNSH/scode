# W5-index - report

| Status | FffIndex BLOCKED (fresh-resolve build) / IgnoreIndex DONE - `opt/w5-index` (not pushed) |
| Owner | W5 agent |
| Last updated | 2026-12-14 |
| Depends on | ADR-0010; PRD 090 sections 4/13, 100 section 2; `research/fff-integration.md` |

## Verdict
- FffIndex BLOCKED exact error (fresh resolution picks notify 9.0.0 stable): `error[E0308] expected Result<Vec<(PathBuf, RecursiveMode)>, notify::Error>, found Result<Vec<WatchedPath>, Error>` + `error[E0004] non-exhaustive` -> `could not compile fff-notify-debouncer-full (lib) due to 2 previous errors` (fff-notify-debouncer-full 0.9.4 `src/lib.rs:633,680` expects notify 9.0.0-rc.x API).
- Root fix (outside allowed scope, do not work around): `cargo update -p notify --precise 9.0.0-rc.8` in workspace `Cargo.lock`. With that pin ALL fff numbers/tests below were measured green under `--features fff`; shipped default is `--features` off so trait+IgnoreIndex are green on a fresh tree. Flip `fff` to default once the pin lands.
- Fallback shipped: `open_best` returns IgnoreIndex + warning when fff is disabled/fails init; never panics.

## Files (only `crates/scode-index/**` + this report)
- `src/lib.rs` trait/types/`StoragePaths`/`WatchHandle` (75 ms coalescing)/`open_best`; `src/fff_engine.rs` (`fff` feature); `src/ignore_engine.rs`; `src/scorer.rs`; `src/watch.rs`; `Cargo.toml`; `benches/index_bench.rs`; `tests/{index_integration,grep_rule,hooks,rss,common}`.

## Public API
- `FileIndex: Send+Sync { wait_ready, search_paths, watch, record_open, stats, reset_persistent, close(self), warnings(default) }`; `FffIndex::open(root, storage)` + `self_test_hooks_unchanged()` (feature `fff`); `IgnoreIndex::open(root)`; `open_best(root, storage) -> (Box<dyn FileIndex>, EngineId)`; `IndexStats{files,dirs,bytes,complete,capped,engine,rss_bytes}`; `PathMatch{path,score,frecency,source}`; `IndexEvent{kind,path,old_path}`; `WatchHandle::{recv,recv_timeout,try_recv}`; `MAX_ENTRIES=500_000`; custom-cap constructors.
- fff options exact (0.12.0 `file_picker.rs:657-680`): `enable_mmap_cache=false`, `enable_content_indexing=false`, `cache_budget=Some(ContentCacheBudget::zero())`, `mode=Neovim`, `watch=true`, `follow_symlinks=false`. LMDB only under `storage/lmdb-v1/{frecency,queries}` (destroy+recreate on open failure/oversize, `reset_persistent` deletes env dirs).

## Dependency direction
- Default `cargo tree -p scode-index -e normal --prefix none | awk '{print $1}' | sort -u`: aho-corasick bstr crossbeam-deque crossbeam-epoch crossbeam-utils globset ignore libc lock_api log memchr parking_lot parking_lot_core proc-macro2 quote regex-automata regex-syntax same-file scode-index scode-proto scopeguard serde serde_core serde_derive smallvec syn thiserror thiserror-impl unicode-ident walkdir (banned scan all 0: nsh tokio scode-doc lsp-types grep-searcher serde_json gix libgit2-sys fff-search).
- With `--features fff` banned scan: nsh=0 tokio=0 scode-doc=0 lsp-types=0 grep-searcher=0 gix=0 libgit2-sys=0 git2=0; exceptions transitive only: `serde_json=1` via fff-search -> heed(default `serde-json`) -> heed-types -> serde_json (unavoidable, features are additive; not direct, not in public API) and `fff-grep=1` via fff `ripgrep` feature. `cargo tree -e features -i gix` -> `error: package ID specification gix did not match any packages` (absent); no libgit2 package resolves.

## Tests
- Default: `cargo fmt --check` OK; `cargo test` 18 passed (11 unit + 1 grep-rule + 6 integration); clippy `-D warnings` clean; `cargo doc` (`RUSTDOCFLAGS=-D warnings`) clean; bench `--no-run` OK.
- `--features fff` (notify rc8 pin): `cargo test` 23 passed + 1 ignored (rss); clippy/doc/bench-no-run clean in both modes. Parity: 140067/140067 IgnoreIndex hits also returned by FffIndex over 200 random queries on a 5k tree (limit 5000), 0 failures (queries were exact substrings; fff typo tolerance found no extra needed here). Determinism (two opens), lowered cap, garbage-LMDB recovery, reset-deletes-envs, hooks-unchanged self-test, and create/rename/delete watch (both engines) all pass.

## Bench table (Divan, fixture under `$HOME/cache/w5-index-fixtures`, fff caches disabled)
| Bench | Fixture | Measured | Budget | Verdict |
|---|---|---|---|---|
| `index_100k_warm` | 100k files, 2nd open | median 234.9 ms (n=5) | <= 2 s | PASS |
| `quick_open_100k_warm` p95 | 100k, queries main rs/config/mod/lib | p50 4.85 ms, p95 8.61 ms (n=120) | <= 50 ms p95 | PASS |
| `quick_open_ignore_100k` p95 | same, IgnoreIndex | p50 4.30 ms, p95 6.10 ms (n=120) | < 150 ms p95 | PASS |
| `rss_200k` | 200k files, VmRSS delta | bench 30.1 MiB; ignored test 35.8 MiB | <= 80 MB | PASS |
- Engine/files printed per bench (`BENCH_SETUP`/`BENCH_RSS`): fff 100000/200000 files complete=true, mmap/content caches stayed disabled. Vendor fff numbers not used.

## Honest misses / fallback
- fff has no walker cap: wrapper sets `capped=true` above cap + `set_full_parallel_indexing(false)`, but cannot stop fff feeding internally (lowered-cap test: fff still indexes all, still answers). Hard cap only in IgnoreIndex (walk quits at cap). Written fallback stands.
- IgnoreIndex watch is 50 ms polling snapshot-diff (no OS watcher dep allowed); fff watch = fff 50 ms debounce + wrapper 75 ms coalesce. `close(self)` is not callable via `Box<dyn FileIndex>` (drop is equivalent, documented).

## Open questions / reviewer focus
- Root: pin notify rc8 (above) or bump fff fork for notify 9.0.0 stable; then flip default feature. Also decide literal `serde_json`-free tree rule vs heed transitive exception.
- Review focus: panic-hook restore in self-test (own test binary, serialized), 5 s `wait_for_watcher` in `watch()`, LMDB reset re-init on noop handles, fff 500k hard-cap gap, `.scodeignore` for fff ripgrep walker (fff-integration Q1, unchanged).

## Resolution (orchestrator, after merge)
The BLOCKED was resolved without touching fff: the whole graph now pins `notify =9.0.0-rc.8` + `notify-debouncer-full =0.8.0-rc.3` (the debouncer release targeting rc.8), so cargo resolves ONE notify copy that fff-search 0.12.0, its fork and `scode-workspace` all compile against. Root cause, verified on crates.io: fff-search 0.12.0 (published 2026-12-14) and `fff-notify-debouncer-full 0.9.4` carry pre-release caret requirements (`^9.0.0-rc.8`, `^9.0.0-rc.4`) that notify 9.0.0 stable (2026-11-21) satisfies, so cargo unifies to the stable whose `WatchedPath` API the fork predates. `fff` is now the default feature; `--no-default-features` builds trait + IgnoreIndex only. Full workspace: 332 tests green, LMDB/heed/fff compile. This is the release-candidate notify pin ADR-0010 anticipated; revisit when fff-search publishes a stable-notify release.
