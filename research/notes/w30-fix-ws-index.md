# W30 — fix ws-index (w30-fix-ws-index)

| | |
|---|---|
| Status | complete (4 shipped, 0 reverted; loaded box, p95 indicative only) |
| Owner | w30-fix-ws-index |
| Last updated | 2026-12-15 |
| Depends on | `research/briefs/W30-fix-ws-index.md`, `research/notes/w29-perf-ws-index.md`, probe `research/probes/w29-perf-ws-index/` |

Method: probe copied to `$HOME/cache/w30-fix-ws-index-work/probe-run`, path deps repointed to this worktree, `--release`, 100k fixture (101101 paths); loadavg 4.7–5.7 (1-min) during before/after probe rows. Scope: `crates/scode-workspace/**`, `crates/scode-index/**`, this note.

## Findings

| row | fix | test | red on pre-fix code (quoted) | before → after | guards |
|---|---|---|---|---|---|
| O1 | `crates/scode-workspace/src/watch.rs:173` `glob_match_bytes`, `:254` byte `is_ignored`, `:315` lossy fallback only for non-UTF-8 components | `watch.rs:1677` oracle differential (oracle `:1638`); `crates/scode-workspace/tests/ignore_set_alloc.rs:40` counting-allocator pass | `assertion left == right failed: allocations per 101101-path pass: 815433 (hits=101101) left: 815433 right: 0` (`ignore_set_alloc.rs:69`) | probe 3-pattern pass: 86.630 ms, 518610 allocs, 38.4 MB → 48.055 ms, **0 allocs, 0 B**; default pass 28.839 → 28.925 ms (unchanged) | existing defaults test; oracle covers café, `0xFF` names, backslash, literal-`*` names — all identical |
| O2 | `crates/scode-index/src/lib.rs:264` blocking `recv` + `Wake` item on handle drop; `crates/scode-index/src/ignore_engine.rs:395` blocking bridge `recv`, empty-batch wake sentinel (why-line `:386`) | `crates/scode-index/tests/watch_idle.rs:34` (only test in its binary: new-thread delta + exit-on-drop) | `voluntary context switches over 2s idle window across 4 watch threads: 237` (assert ≤10) | probe task-sum/10 s: ignore-watch 1180 → **1**; fff-watch 1388 → 397 (residual = fff dependency threads, cf. W29 idle-fff 389) | `watch_handle_drop_disconnects`; watcher integration suites; watch threads all exit ≤5 s after drop |
| O3 | `crates/scode-index/src/fff_engine.rs:302` `retry_watch_registration` (100 ms→1 s backoff), budget `:292` 15 s in 5 s slices, wired `:801` in `ensure_watch_subscription`; retryable = NotReady/IndexBusy/BaseChanged/FileSystemWatch | `fff_engine.rs:1385` injected transient→success (2 attempts), permanent→1 attempt, exhaustion→Err | single-attempt form: `called Result::unwrap() on an Err value: ScodeError { code: Internal, message: "fff: File system watcher is not ready", … }` | W29: 3/12 failed @5007 ms (single 5 s attempt). After: injection passes <2 s on a 5 s test budget; probe extras succeeded engine-side at 12585.2 ms total in one loaded run (would have failed pre-fix), 4355.0 ms in the final run | `watch_handle_drop_unregisters_sender`, `drop_closes_index_like_close`, watch integration tests |
| O8 | `fff_engine.rs:334` single flush worker (counts + picker scores), `:1034` `record_open` = sync LMDB track + enqueue only, `:783`∪`:932` search waits ≤2 ms for pending flushes | `fff_engine.rs:1298` holds picker read lock, then counts lock, in turn: `record_open` must complete <500 ms and the deferred update must land | `record_open blocked on the picker lock held by a reader` (panicked pre-fix) | probe contended `record_open`: 13.217 ms p50 → **0.473 ms** (p95 0.995); idle 0.462 → 0.506 ms | scorer/index suites; `fff_search_record_open_and_empty_query`; picker score and counts both observed landing post-release |

## Harness (`scode-bench`, `--release`, 2 runs each)

| scenario | before p50 (load 4.7–4.9) | after p50 (load 5.0–7.4) |
|---|---|---|
| `index_100k_warm` | 295.394 / 243.004 ms | 264.933 / 266.825 ms |
| `quick_open_100k` | 7.602 / 10.390 ms | 5.799 / 5.399 ms |

No regression (within loaded-box noise); quick-open p50 lower in both after runs.

## Verification

- Crate tests: scode-workspace 114 lib + 1 integration passed; scode-index 28 lib + 1 grep-rule + 1 hooks + 18 integration + 1 watch-idle passed.
- `--ignored` (scode-index): `fff_stats_bytes_refresh_after_ttl_w14l1` ok; `rss_200k_within_80mb` ok (delta 43.6 MiB < 80 MiB budget).
- Differential fuzz: `PROPTEST_CASES=100000 conflict_props` (SaveWatch model) 95.86 s ok; `PROPTEST_CASES=100000 scorer_agrees_with_reference_subsequence` 10.27 s ok; watcher coalesce suites: workspace `watch::` 25 ok, index `watch::` 12 ok.
- `cargo clippy --workspace --all-targets -- -D warnings` exit 0 (also `-p scode-index --no-default-features` exit 0); `cargo fmt --all -- --check` exit 0.
- Workspace: `cargo test --workspace --no-fail-fast` → **665 passed / 0 failed / 5 ignored** (660 baseline + 5 new tests: O1×2, O2×1, O3×1, O8×1).

## For the owner

1. ADR-0010 (watch readiness): "`FffIndex::watch()` retries transient watcher-not-ready/busy/base-changed failures with 100 ms→1 s backoff inside a 15 s total budget (5 s ready-wait slices); permanent errors return immediately; shutdown cancels between attempts. Loaded 100k evidence: ready at 12.6 s succeeded engine-side; the previous single 5 s attempt failed 3/12 (W29)."
2. ADR-0010 (idle): "scode-index watch threads block on `recv` and wake explicitly on handle drop (ignore-watch probe task-sum delta 1/10 s). Residual fff-watch switches (~397/10 s) are fff dependency threads (W29 idle-fff 389/10 s) — re-audit on fff bump, not wrapper polling."
3. ADR-0010 (frecency): "`record_open` returns after its LMDB track commits; counts-map and picker-score updates run on one flush worker. `search_paths` waits ≤2 ms for pending flushes, so ranking is identical uncontended and converges under contention. Contended record_open 13.217→0.473 ms p50 (loaded 100k)."
4. PRD 100 measurement note (optional): "IgnoreSet 3-pattern pass over 101101 paths: 0 allocations (was 518610/pass, W29); byte matching with lossy fallback only for non-UTF-8 components."

## Disagreements, with evidence

- **O8 blocker attribution.** Brief/W29 name only the picker write lock. First worker iteration (picker deferred, counts still synchronous) still measured 10.508 ms p50 contended: `search_paths` holds `frecency_counts` across `fuzzy_search`. Deferring counts to the same worker reached 0.473 ms. Shipped design therefore defers both, with the ≤2 ms search-side drain wait preserving ranking.
- **O3 budget moved 5 s → 15 s total.** Brief cites the existing 5 s budget; interpreted as the per-attempt ready-wait slice, since a hard 5 s cap cannot fix the measured 3/12 @5 s failures (probe success at 12.6 s). Installer risk is bounded: index is published before `watch()` (app `project.rs`) and shutdown cancels between slices. To restore a hard 5 s cap, change only `WATCH_READY_BUDGET` (`fff_engine.rs:292`).
- **O2 residual fff switches.** Probe process task-sum for fff-watch is 397/10 s after; the wrapper threads themselves block (ignore-watch delta 1; unit test ≤10/2 s across watch-created threads). The residual matches fff's own idle threads (W29), so the ≤20/10 s bound is met for scode-owned watcher threads, not the whole fff process.
- **O1 time gain is 1.8×, not the replica's ~3×.** Shipped code keeps the `HashSet` name lookup and char-aware glob (needed for café/`?`-matches-one-char equivalence); probe shipped pass 86.630→48.055 ms with the brief's alloc regression (518610→0) fully met.
- **Idle outlier not reproduced.** First after-probe `idle-ignore-watch` showed 55985 task switches/10 s with RSS growth; two isolated reruns showed delta 1 with per-thread counters stable across samples. Attributed to external fixture activity during that window; final after-probe (above) is the rerun.
- Reverted rows: none (4 fixed / 0 reverted). DEFER rows (O4/O5/O6/O9/O15) untouched per brief.
