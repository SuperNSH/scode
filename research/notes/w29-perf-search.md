# W29 — w29-perf-search: scode-search to the floor

| Status | Complete (measured; 100k first-results unproven under shared-box load) |
| Owner | w29-perf-search agent; orchestrator t5g |
| Last updated | 2026-12-15 |
| Depends on | `research/briefs/W29-common.md`, `W29-perf-search.md`; `ROOT-CORE-SUMMARY.md` §search; `docs/prd/030:169`, `050:143-169`, `090:88-101,192`, `100:68-70`; `specs/tla/SearchCancel.tla` |

Method/box: 6 vCPU EPYC (AVX2/AVX-512), stable rustc 1.100.1, `--release`, `CountingAllocator` (`crates/scode-bench/src/alloc_tracker.rs`), `black_box`, ≥3 warmup + ≥30 iters (15 dense/structural, 7 sweeps, 10 cancel, 3×100k). Load 1-min: run2 6.63→6.86, run3 5.76→5.39, run4 verify ~9.1 (sibling cargo) → p95 untrusted everywhere (load>3); p50/min/ratios primary. **Verified** = probe command run; "replica/derived/est" = scratch copy or component arithmetic, labeled. Correctness suites not rerun (read-only wave); replica equivalence checked in-probe (mapper equal, searcher counts 20=20, fast-UTF16-len equal).

## 1. Hot-path map (p50 ms; allocs/bytes per op unless stated)

| Path `fn (file:line)` | p50 (allocs, bytes) | PRD budget | Verdict |
|---|---|---|---|
| Query compile regex, internal `validate`+rebuild (`text.rs:191,1231,1264-1265`) | 6.464 ms (14943, 3.143 MB) | start ≤30 ms (`030:169`) | Pass; single bundle 2.761 ms → O3 |
| Query compile literal, internal (same lines) | 0.006 ms (139, 17 KB) | ≤30 ms | Floor |
| Slice absent 5 MB (`search_contents text.rs:1714-1751`) | 10.654 ms (164, 2.189 MB) vs `memmem` oracle 0.152 ms | — (oracle ratio) | 70× oracle, mapper-dominated → O2 |
| Slice many-match rows (`Collector text.rs:1864`) | 11.468 ms / 20409 matches = 1.78M rows/s (4.01 allocs/match, 316 B/match) | — | Ceiling §3; clone share → O6 |
| Workspace sparse 2k files w0 (`pool.rs:235`) | 33.136 ms total (21232, 159.5 MB); 20 hits | — | Searcher-build allocs → O1 |
| Workspace 100k walker ttfirst/total (`search_text`) | run3 360/1102 ms, run4 1506/3152 ms (n=3, load 5.8 vs 9.1) | first ≤400 ms p50, ≤1.5 s p95 (`100:68`; `090:192`) | **Unproven** on shared box (fixture: 360 B files, no `.gitignore`) |
| Workspace 100k index+prefilter ttfirst/total (`prefilter_dispatch text.rs:1506`) | run3 356/483 ms, run4 936/968 ms (n=3) | same | Total pass; ttfirst chunk-gated → O4 |
| Structural 10k ttfirst/total (`search_one_file structural.rs:1303`) | run3 6.923/179.6 ms, run4 11.553/571.3 ms (n=3) | first ≤100 ms p50/≤300 ms p95, full ≤8 s (`100:70`; `050:169`) | Pass, 9-14× margin (small-file fixture) |
| Structural parse+DFS 300 files (`structural.rs:1334`) | 4.043 ms = 36% of w1 total 11.239 ms | — | Prefilter ceiling → D1 |
| Cancel→return text / structural (`cancel.rs`, `pool.rs:235`) | 1.036 ms / 1.000 ms p50, n=10 | qualitative (`090:97`; `050:143`) | Pass measured |
| Palette 10k query (`palette.rs:57`) | 0.854 ms (2 allocs; 422 KB pre-truncate result vec) | ≤16 ms (`010` F-03 via `palette.rs:3`) | Floor, 5% of budget |
| Single-file search fixed cost (`search_text` root=file) | 1.613 ms (304 allocs); spawn-7 alone 0.203 ms | start ≤30 ms (`030:169`) | Pass → D4 |

## 2. Opportunities, ranked by measured gain

| ID | Change (file:line) | Measured before → after | Target | Invariant + guard | Effort | Verdict |
|---|---|---|---|---|---|---|
| O1 | Reuse one `Searcher` per worker in `search_contents` (`text.rs:1741-1751` builds per file; 72 KB buffer alloc/build measured) | Replica sweep 2000 files: 2.505 ms / 4000 allocs / 147.456 MB → 0.323 ms / 2.1 allocs / 0.074 MB; counts equal 20=20 | WS alloc ≤1 KB/file amortized; 100k walker 7.55 GB/search → est ~0.35 GB (derived) | Per-slice Sink semantics; guard `rg_parity` differential + replica equiv | S | **DO** — largest alloc win, no output change |
| O2 | Defer `Utf16Mapper` to first match + `memchr` line starts + fast UTF-16 len (`text.rs:1429,1730`; `structural.rs:1335`) | New 5 MB ASCII: 5.263→0.469 ms, 2.097→1.048 MB; new+UTF16(end): ASCII 7.078→0.558 ms, CJK 1MB 1.595→0.487 ms; equiv checks true | Absent slice at grep floor (est 0.2-0.3 ms component-sum vs 10.654 ms) | UTF-16 ranges; guard rg-parity + coordinate tests (`text_search.rs`, w14 regressions) | M | **DO** — removes 82% of absent-slice cost |
| O3 | Single compiled bundle: `validate` returns matcher+range-regex+resolved-case, threaded through `search_text`/`search_slice` (`text.rs:191,1264-1265,1617-1618`); app dirty loop reuses it (`crates/scode-app/src/search.rs:251`) | Regex internal 6.464 ms/14943/3.143 MB → single 2.761 ms/7472/1.573 MB (-57%); small regex slice total 5.638 ms (compile-dominated); 100 dirty docs ≈640 ms derived → 2.8 ms once | Compile ≤3 ms p50 regex | Fast-path equivalence (rust-fast-path-equivalence): bundle only on validate-Ok, keyed by full query fields, `max_results` excluded; guard rg-parity + validate-error tests | M | **DO** |
| O4 | Prefilter ordered sub-chunks ≤256 files via bounded ordered pipeline (`text.rs:1523` chunk=paths/workers = 16667 @100k) | Replica ttfirst-send chunk334 min 4.197 ms → chunk64 min 2.032 ms; 100k index ttfirst 356 ms p50 chunk-gated → est ~ms-scale first sub-chunk scan (derived) | Index ttfirst ≪ walker ttfirst at 100k | Dispatch order + per-file cancel checks; guard ordering tests + `cancel_props` | M | **DO** — replica gain small at 2k (spawn-bound), decisive arithmetic at 100k |
| O5 | `read_capped` reserves from existing metadata (`text.rs:1754-1773,1792`) | Sweep 2000: 22.631 ms / 8.151 MB → 18.127 ms / 4.059 MB (-20%, allocs unchanged) | Bytes = content bytes | Cap check on buf len unchanged; guard oversize/binary tests | S | **DO** |
| O6 | `on_match(&FileMatch)` / `on_match(&StructuralMatch)` (`text.rs:1183,1686`; `structural.rs:1075`) | Construct+emit 10k: 1.615 ms/40002 allocs → move-bound 0.971 ms/20002 (-40%, -2 allocs/match); retaining sinks neutral, non-retaining save the bound | Per-match allocs 4.01→~2 (slice) | `on_file_done` prefix (W9 L2) preserved under `&`; guard sink-contract tests w9/w14 | M (breaking) | **DO** — decide before UI sinks land; gain sink-dependent |
| O7 | Lang filter: no `to_ascii_lowercase` alloc per file (`structural.rs:1128`; keys lowered at `:1106`) | 100k checks: 7.149 ms/100000 allocs → 4.002 ms/0 allocs (eq_ignore_ascii_case replica) | 0 allocs/file filter | Extension equality semantics unchanged; guard structural language-filter tests | S | **DO** (small, zero-risk) |
| D1 | Structural literal prefilter (skip parse when required literal absent) | Parse+DFS: all300 4.043 ms → subset30 0.422 ms + memmem scan 0.002 ms; end-to-end ceiling ≈32% of w1 (component-derived est) | Structural ttfirst (already 9-14× under budget) | False-negative risk: no guaranteed-required-substring extractor for ast-grep patterns (whitespace/meta, e.g. `$A + $B`) | L | **DEFER** — needs extractor + differential fuzz; no budget pressure |
| D2 | Cross-search query-string compile cache (LRU) | Unmeasured hit rate; typing changes pattern per keystroke | Compile on repeats | Key must cover all query fields; bounded eviction design needed | M | **DEFER** — O3 covers the measured repeat (dirty loop) |
| D3 | Walker-path prefilter / bigram (`090:95` fallback) | 100k ttfirst unproven (360-1506 ms across runs/loads) | 100k first-results budget | Fallback trigger is a quiet-box budget failure, not yet established | M | **DEFER** — O1/O2/O4 first, then quiet remeasure |
| D4 | Session-owned pool/walker reuse across searches | Spawn-7 = 0.203 ms p50 (small); single-file fixed 1.613 ms mostly walker/ignore rebuild (freshness-required) | Search start ≤30 ms (already pass) | Pool lifetime/API ownership belongs to UI-composition wave | L | **DEFER** |
| D5 | Measure real fff enumeration `search_paths("")` paging (`crates/scode-index/src/fff_engine.rs:765`) | Unmeasured (fake index in probe); enumeration metadata+sort inside 100k index total 483 ms (run3) | Index-path total/ttfirst | fff paging cost at 100k unknown | S (measure) | **DEFER** — measure on quiet box at 100k |
| D6 | Dirty-rope copy cost (`crates/scode-app/src/search.rs:227` `shadow.text()` → `shadow.rs:807` `rope.to_string()`, then `search_slice`) | Unmeasured (probe memcpy oracle was elided, 0.000 ms — invalid, no number claimed) | Per-dirty-buffer overhead | O3 removes the larger measured per-dirty compile first | S (measure) | **DEFER** — measure rope fixture if many-MB dirty sets matter |
| N1 | `line_text` via `Box::<str>::from` instead of `to_owned().into_boxed_str()` (`text.rs:1841`) | 0.1793→0.1764 ms /10k lines (<2%), identical allocs/bytes | — | — | S | **NO** — no measured gain |
| N2 | Rewrite `SmartScan` without `Vec<char>` collect (`text.rs:238`) | 810-char regex resolve 0.0033 ms/1 alloc vs literal 0.0020 ms/0 allocs (µs scale vs 2.761 ms bundle) | — | O3 resolves once per bundle anyway | S | **NO** |
| N3 | Hand SIMD kernels / `-C target-cpu=native` for grep scan | Grep absent stage already at `memmem` oracle (0.1114 vs 0.1154-0.1523 ms @5 MB); Teddy/memchr runtime dispatch (rust-simd-crates) | — | Native flag breaks portability + shared-cache reuse (common rules) | — | **NO** |

## 3. Floors reached (measurement that proves it)

- Grep literal absent scan at oracle: reuse-`Searcher` NullSink replica 0.1114 ms p50 @5 MB vs `memchr::memmem` oracle 0.1523 ms p50 / 0.1154 ms min — within noise. Remaining absent-slice cost after O2 = duplicate NUL pre-scan (`text.rs:1727` `contains(&0)`, ~one SIMD pass) + compile 0.006 ms (est component-sum 0.2-0.3 ms).
- Palette: 0.854 ms p50 = 5% of the 16 ms budget (floor for this scorer shape).
- Literal compile (0.006 ms internal) and structural validate (0.0039 ms): trivial floors, no headroom claimed.
- Cancel drain: ~1.0 ms p50 both kinds (n=10); bounded structurally by inflight window ≤512 files (`lib.rs:60`) and per-file caps (5 MB text / 2 MB structural).
- Max sustainable rows/s this box (CollectSink storing all, load 6.6): slice 1.78M/s p50 (2.15M/s min-derived); end-to-end walker dense 757k/s p50 (1.23M/s min-derived, 80k matches). Quiet-box ceiling will be higher; treat as load-inflated lower bounds.

## 4. For the owner

- `docs/prd/100-performance.md §2: add rows "Text-search compile (regex, single bundle) ≤3 ms p50" and "Workspace search allocated bytes ≤1 KB/file amortized (2k-file fixture)"` — DO
- `scode-search: validate returns compiled bundle (matcher + range regex + resolved case) threaded through search_text/search_slice; app dirty loop builds it once` — DO
- `docs/prd/090-workspace-io.md §5: index prefilter dispatches ordered sub-chunks ≤256 files through a bounded ordered pipeline (no unbounded thread fan-out)` — DO
- `scode-search (pre-1.0 breaking): MatchSink::on_match(&FileMatch), StructuralSink::on_match(&StructuralMatch), decided before UI sinks land` — DO
- `docs/prd/100-performance.md §2 note: 100k first-results budget re-gated on the quiet reference box with a .gitignore-bearing fixture (shared box measured 360-1506 ms p50, unproven)` — DO
- `No cross-search query-string compile cache until hit rate is measured on typing traces` — DEFER

## 5. Probes

`research/probes/w29-perf-search/` = `Cargo.toml`, `Cargo.lock`, `src/main.rs`, `README.md` (one re-run command; fixtures generated under `$HOME/cache/w29-perf-search/fixtures/`, no `target/` committed — shared `CARGO_TARGET_DIR`). Raw run logs: `$HOME/cache/w29-perf-search/run2.txt` (micro), `run3.txt` (+100k/10k), `run4.txt` (committed-copy verification). Techniques cited: rust-fast-path-equivalence (O3/D1), rust-simd-crates (N3, memchr oracles), rust-parallel-cache + rust-shared-work (O1/O4 bounded ordered pipeline), rust-ownership-reuse (O2/O6, counted allocs first), rust-string-perf (O7, N1).