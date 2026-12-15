# W29 perf — scode-workspace + scode-index (w29-perf-ws-index)

| | |
|---|---|
| Status | complete (measured, loaded box; p95 untrusted — see Method) |
| Owner | w29-perf-ws-index |
| Last updated | 2026-12-15 |
| Depends on | `research/briefs/W29-common.md`, `research/briefs/W29-perf-ws-index.md`, `docs/prd/090-workspace-io.md`, `docs/prd/100-performance.md`, ADR-0010, `specs/tla/SaveWatch.tla` |

**Method.** Probe `research/probes/w29-perf-ws-index/` (modes `walks collect fff ignore app quick save detect coalesce ignoreset watchstart latency extras idle-*`, plus standalone `hashbench.rs`); `--release`, CountingAllocator, `black_box`, ≥30 reps (10–12 for open/watchstart), p50/min, in-process oracles. Fixture `index-100000-tree`: 100001 files, 1100 dirs (+root). Box: 6 vCPU EPYC, 1-min load 4.8–16.2 throughout (sibling cargos running) → **all p95 untrusted**; p50/min + ratios are the evidence. `walks/collect/extras/watchstart/latency/idle-*` from rebuilt binary 19:28 (after count-visitor root-skip + `Arc::try_unwrap`-after-drop fixes, assert-verified in-run); `fff/app/quick/save/detect/coalesce/ignoreset` from the 19:07 binary full run (same code paths); hash variants from `hashbench.rs` 19:30. Units ms unless stated.

## 1. Hot-path map

| Path (fn file:line) | p50 | p95* | allocs/op | bytes/op | PRD budget | Verdict |
|---|---|---|---|---|---|---|
| App open→first rows fresh (`project.rs:328`, installer :400) | 252.4 | 347.9 | — | — | ≤100 (090:189) | FAIL loaded; known harness 83–107 |
| ↳ fff `open_best` return sync (`fff_engine.rs:348`, pre-count :359) | 113.0 | 128.2 | 316362 | 59.0 MB | — (bounds above) | sync walk = floor |
| ↳ fff open→complete | 772.4 | 885.5 | — | — | ≤2000 warm (090:190) | PASS 2.3× loaded |
| ↳ ignore first stats files>0 (`ignore_engine.rs:241`) | 7.30 | 14.13 | — | — | ≤100 | floor proof for O4 |
| ↳ ignore open→complete | 242.7 | 272.9 | — | — | ≤2000 | PASS |
| fff `watch()` after ready (`fff_engine.rs:678`, 5 s wait) | 2147.1 | 5007.4 | — | — | — | 3/12 FAIL not-ready |
| ignore `watch()` subscribe 100k (`ignore_engine.rs:361`) | 170.4 | 207.3 | 215303 | 16.5 MB | — | tiny floor 1.0 ms |
| Quick-open fff 10q lim50 (`fff_engine.rs:849`) | 4.0–51.4 | 8.8–78.9 | 196–86471 | 1.9–30.1 MB | p95 ≤50 warm (090:191) | loaded UNTRUSTED; known warm p95 10.5 |
| Quick-open ignore fallback | 3.5–9.2 | 3.8–17.0 | 0–52 | ≤8.9 KB | p95 ≤50 | beats fff under load |
| fff `stats()` cached / post-TTL refold (`fff_engine.rs:275` 250 ms) | 0.022 / 0.340 | 0.051 / 0.447 | 1 | 2048 | — | ≤0.34 ms per 250 ms |
| Save 1 MiB FileDir (`fs.rs:609`) | 8.76 | 11.90 | 4 | 225 | ≤20 ack (090:194) | PASS; §3 decomposition |
| `hash_bytes` 1 MiB shipped FNV (`fs.rs:28`) | 1.180 | 1.247 | 0 | 0 | in save ≤20 | O15 lane32 replica 0.073 |
| Detect utf8 1 MiB (`encoding.rs:807`) | 0.024 | 0.032 | 0 | 0 | open-file (100:49) | = memcpy oracle, floor |
| Detect latin1 1 MiB (`encoding.rs:681` full chardetng) | 55.5–63.8 | 66.5–115.0 | 10 | 122908 | — | 2300× utf8; O7 |
| Coalesce 1k / 20k cd / 20k rename-chains (`watch.rs:745`) | 0.169 / 5.69 / 46.67 | 0.243 / 14.3 / 93.9 | 1011 / 20014 / 160087 | 141 KB / 2.3 / 18.6 MB | batches ≤1k (090 §3) | normal fine; chains O9 |
| IgnoreSet default 101101 paths (`watch.rs:200`) | 30.33 | 40.59 | 0 | 0 | — | 0.30 µs/path fine |
| IgnoreSet 3-pattern pass | 88.36 | 118.2 | 518610 | 38.4 MB | — | O1 (byte replica 29.69/0/0) |
| Watcher start Recursive 1100 dirs (`watch.rs:940`) | 82.27 | 85.68 | 250743 | 20.5 MB | off first-rows path | = raw notify 81.12, floor |
| Create→batch ws / ignore / fff | 76.53 / 152.1 / 125.7 | 78.3 / 153.5 / 142.7 | — | — | ≤100 total (090:193) | ws floor; index exceeds |
| Idle voluntary switches/10 s, task-sum | none 1, ws 1, ignore-watch 1185, fff 389, fff-watch 1378 | — | — | — | idle CPU 0.0% (100:35) | O2 two poll loops |
| Walk count-only std/t0/t6/t1/nogit | 51.1/64.0/63.6/73.5/60.2 | 87.0/76.4/79.4/100.1/72.3 | 104405/~316k | 2.1MB/~58MB | — | syscall-bound, t0≈t6 |
| Collect boxed+stat/arena+stat/boxed-nometa (`ignore_engine.rs:136` replica) | 163.1/155.5/70.5 | 204.6/168.7/93.2 | 417653/316373/417655 | 69.4/66.3/69.9 MB | — | stat ≈57% (O6) |
| `record_open` ignore idle/during; fff idle/during | 0.000/0.000; 0.507/9.99 | 0.000/0.136; 2.51/20.9 | —† | —† | — | fff picker-write lock; O8 |

\* p95 untrusted (load >3 throughout). † during-search allocs polluted by background search thread (process-global counter) — time only.

**L6 atom decomposition.** First rows are bounded below by `open_best` return: installer publishes only after `open_best` returns (`project.rs:436`), partial `IndexReady` requires an installed index (`poll.rs:690`). That sync return (113.0 p50 loaded) = merged pre-count+supplement walk (`fff_engine.rs:215,359`; count-only floor 51–64 ms) + 2 LMDB opens + picker spawn (316362 allocs/59.0 MB, mostly supplement paths). Watcher creation is already off-path (parallel thread, `project.rs:417`). Scan-to-complete (772 ms) and `watch()` ready-wait (median 2.1 s; 3/12 ≥5 s failures) sit behind first rows — unless `watch()` fails: only `RescanNeeded` queued (`project.rs:450`), no retry anywhere (`poll.rs:682` reads installed handle only).

## 2. Opportunities (ranked by measured gain)

| id | Change (file:line) | Measured before → after | Budget | Invariant + guard | Effort | Rec |
|---|---|---|---|---|---|---|
| O1 | Byte pattern match in `IgnoreSet::is_ignored` (`watch.rs:200`): drop per-path `to_string_lossy`+`replace`+`into_owned` | 88.36 ms, 518610 allocs, 38.4 MB → **29.69 ms, 0, 0** /101101 paths (3.0×); replica differential-asserted incl. café + 0xFF names | pattern pass ≈ default pass | exact-match semantics; guard `ignore_set_defaults_and_user_patterns` (`watch.rs:1512`) + non-UTF8 differential test | S | **DO** |
| O2 | Blocking recv instead of polls: `lib.rs:259` `recv_timeout(10ms)`+alive, `ignore_engine.rs:392` `recv_timeout(50ms)` | idle/10 s ignore-watch **1185**, fff-watch **1378** (≈100/s+20/s by construction) → ~2 predicted (estimate) | idle CPU 0.0% (100:35) | exit-on-drop semantics; guard `watch_handle_drop_unregisters_sender` (`fff_engine.rs:1091`) + idle rerun | S | **DO** |
| O3 | Retry fff `watch()` w/ backoff in installer (`project.rs:439` 1 attempt; `fff_engine.rs:678` 5 s) | fail 3/12 @5007 ms → probe retry ok attempt 1 @323 ms elapsed | index stays watched | late-install reconcile exists (`project.rs:480` drain+replay); guard app lifecycle tests | S | **DO** |
| O4 | Publish IgnoreIndex placeholder, swap to fff when ready (`project.rs:400`) | atoms: fff open return 113.0 vs ignore first>0 **7.30 ms**; integrated **unmeasured** (read-only wave) | ≤100 (090:189) | IndexReady partial/complete contract (`poll.rs:714,723` W15 L1); guard `open_project_100k_to_first_rows` (`app_bench.rs:125`) | M | DEFER |
| O5 | Drop 2nd 75 ms window for debounced sources (`lib.rs:265` after `ignore_engine.rs:366`) | ignore latency 152.1=75+75+2 → ~77 predicted (estimate); fff 125.7=50+75 | ≤100 total (090:193) | SaveWatch exactly-once (`specs/tla/SaveWatch.tla`); cross-emission bursts need window — prototype first | S | DEFER |
| O6 | Lazy `metadata()` bytes in collect (`ignore_engine.rs:180`) | boxed+stat 163.1 → boxed-nometa **70.5 ms** (−57%), live bytes same | complete latency | `IndexStats.bytes`/`complete` semantics; guard ignore stats tests | M | DEFER |
| O7 | Bound chardetng/stats sampling in latin1 detect (`encoding.rs:681`, feed ~:730) | 55.5 ms/MiB, linear (4 KiB 0.36) → bounded **unmeasured** | open-file screen (100:49) | W12 fuzz-proven misdetect margins; differential corpus fuzz required | M | DEFER |
| O8 | fff `record_open` fast path w/o picker write lock (`fff_engine.rs:876`) | 0.507 idle → **9.99 ms** during looping search (ignore ≈0) | doc-open stall | frecency ranking; guard scorer/index tests | M | DEFER |
| O9 | Reuse path allocs in rename-chain coalesce (`watch.rs:496`) | 20k chains 46.67 ms 160087 allocs (8.0/input); 1k batch 0.169 fine → unmeasured | ≤1k batches | W12 existence-repair; guard W9/W12 tests (`watch.rs:1611,1707`) + SaveWatch.tla | M | DEFER |
| O15 | Lane-hash for *content* hashing (`fs.rs:28`, `hashbench.rs` replica) | FNV 1.199 → lane8 **0.184** (6.5×) → lane32x4 **0.073 ms/MiB** (16.4×); memcpy oracle 0.024 | save ≤20 | persisted `content_hash` (backup.rs:171,271) + workspace dir names (`storage.rs:113`) — split content/name hash or version bump first | S | DEFER |
| O10 | Arena collect vs `Box<Path>`/entry | 163.1→155.5 ms (load noise), live held 6.89→6.86 MB | — | no gain: stat dominates (O6) | M | NO |
| O11 | Trim save fsync | FileDir 8.76 / FileOnly 7.65 / None 3.36 / std 1.10 | ≤20 (090:194) | durability = SaveWatch invariant; guard fault-step tests (`fs.rs:609`) | — | NO |
| O12 | Lazy per-dir watch registration | 82.27 vs raw-notify 81.12 (1.01×); tiny 0.242 ms | — | already off first-rows path (`project.rs:417`) | — | NO |
| O13 | Walk thread tuning | t0 64.0≈t6 63.6, t1 73.5; gitignore machinery +3.9 ms (0 gitignore files) | — | syscall-bound | — | NO |
| O14 | fff stats TTL fold | refold 0.340 ms / 250 ms (`fff_engine.rs:275`) | — | floor; guard `picker_stats_cache_fresh_follows_key_and_ttl` (`fff_engine.rs:1059`) | — | NO |

## 3. Floors reached

- **Watcher start = dependency floor**: debouncer 82.27 vs raw `notify` Recursive 81.12 ms /1101 dirs (0.075 ms/dir inotify cost).
- **WS watcher latency = design floor**: 76.53 p50 (min 75.53) = specified 75 ms debounce (`watch.rs:37`, 090 §3) + ~1.5 ms.
- **UTF-8 detect = memcpy floor**: 0.024 vs oracle 0.025 ms/MiB. UTF-16LE BOM 0.002 ms. Only latin1/chardetng path is costly (O7).
- **Save**: std truncate-write 1.10 ms = no-durability floor; None 3.36 (+hash 1.18), +file fsync 7.65, +dir fsync 8.76. Rest is device fsync cost — PASS ≥2× loaded. Hash variant headroom is O15, not fsync.
- **Idle**: ws watcher 1 switch/10 s over 3 tasks (task-sum `/proc/self/task`); debouncer blocks indefinitely. Index-watch paths poll (O2). fff w/o handle: 389/10 s in dependency threads (tasks 4→7) — ADR-0010 audit item, not our code.
- **Ignore `stats`/`record_open`** O(1) (~0.000–0.022 ms); walk t0≈t6 proves threads are not the lever at 100k.

## 4. For the owner

1. `090 §13` watcher line — add: "≤100 ms total includes the index watch path; measured double-debounce 152 ms (ignore) / 126 ms (fff): channel window (`lib.rs:265`) ≤10 ms for debounced sources, or budget →160 ms." Decision: amend budget vs accept O5.
2. `090 §13` first-rows — define method **fresh storage per rep**; keep ≤100 ms; loaded fff sync-open floor 113 ms vs ignore first>0 7.3 ms. Decision: approve O4 placeholder-swap prototype in `scode-app`, or relax to ≤150 ms on reference HW pending O4.
3. ADR-0010 consequences — add: "fff `watch()` may fail watcher-not-ready ≥5 s after scan-ready (3/12 @100k loaded; `fff_engine.rs:678`); installer MUST retry w/ backoff (O3); fff internal threads: ~39 voluntary switches/s idle — re-audit on bump." Decision: accept amendment.
4. ADR-0010/`fs.rs` hashing — decide O15 split: content-hash (lane32, 16×) vs name-hash (keep FNV for `storage.rs:113` dir names + persisted backup `content_hash` versioning). Decision: approve split + migration note, or stay FNV.

## 5. Probes

`research/probes/w29-perf-ws-index/`: `Cargo.toml`+`Cargo.lock`, `src/{main,variants,alloc_tracker}.rs` (arena + byte-IgnoreSet replicas in variants, differential-asserted), `hashbench.rs` (FNV/lane8/lane32x4 replicas + memcpy oracle), `README.md` (build + one command per section: `walks collect fff ignore app quick save detect coalesce ignoreset watchstart latency extras idle-*`). No `target/`, no fixtures (`W29_FIXTURE` default `$HOME/cache/w6-bench-fixtures/index-100000-tree`). Raw outputs in scratch `$HOME/cache/w29-perf-ws-index/work/` (results2/ + full run); every number reruns via README.

hc send t5g 'w29-perf-ws-index: DONE 3/7/5 byte IgnoreSet 3.0x eliminating 518610 allocs/pass; idle watcher polls 1185/10s and the 113ms fff sync walk bounding first-rows measured'