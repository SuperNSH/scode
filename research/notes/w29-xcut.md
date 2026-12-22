# w29-xcut — build profile, dependency features, code-profile audit
| | |
|---|---|
| Status | done (measurements complete; owner decisions in §4) |
| Owner | w29-xcut (pi agent) |
| Last updated | 2026-12-15 |
| Depends on | `research/briefs/W29-{common,xcut}.md`, root `Cargo.toml`, PRD 030 §7/§10/§11, PRD 100 §2–§4, `research/probes/w29-xcut/{README.md,results.md}` |

Box: 6 vCPU EPYC, siblings building throughout (1-min load 3.3–14), own target dir (pre-warm 747 s, 236 crates), all `--release`. **Source
caveat:** harness binaries were built 19:41–20:25, before the W30 merges (`c19c295`..`207e885`, 20:25–20:50) — all five variants share that
source, so the ratios hold but absolute p50s are pre-W30; idle/startup probes were built from `41fc800`. Resolution: identical binaries differ by
**±10 %** p50 under this load; smaller profile effects are "no measurable change"; min-of-5-runs is quoted.
## 1. Hot-path map — baseline `lto=thin`, `codegen-units=1`, default target-cpu (2 × `cargo run --release -p scode-bench -- --all --audit`, load 5.1–6.7 / 5.5)
| scenario → hot fn (HEAD 41fc800 lines) | p50 r1/r2 (ms) | p95 r1/r2 | allocs/op | bytes/op | budget p95 | verdict |
|---|---:|---:|---:|---:|---|---|
| observe_typing_10k → `ShadowDoc::observe` scode-doc/src/shadow.rs:1148 | 0.0278/0.0213 | 0.0355/0.0241 | 3.77 | 275 | 2 (PRD 030 §5) | PASS |
| observe_typing_large 1 MiB / 10 MiB → shadow.rs:1148 | 0.0469/0.0372 · 1.03/0.78 | 0.059/0.045 · 1.32/1.03 | 3.77 | 275 | — | NO-BUDGET |
| diff_256kb → `diff_ropes` scode-doc/src/diff.rs:1820 | 0.243/0.250 | 0.297/0.297 | 17 | 1,144 | 5 (M1-03) | PASS |
| diff_10mb → `tier3_cdc_diff` diff.rs:1656 | 3.39/2.81 | 3.93/3.08 | 30 | 31,642 | 5 (PRD 040 §8) | PASS |
| diff_single_line_5mb → diff.rs:1656 | 1.88/0.96 | 1.98/1.28 | 30 | 11,160 | — | NO-BUDGET |
| coords_batch_5k → `batch_byte_to_line_col` scode-doc/src/coords.rs:2346 | 0.0171/0.0166 | 0.032/0.018 | 0 | 0 | — | NO-BUDGET |
| apply_local_echo → `apply_local` shadow.rs:1173 + observe | 0.0088/0.0075 | 0.010/0.009 | 4 | 158 | — | NO-BUDGET |
| snapshot_10mb → `snapshot` shadow.rs:1354 | 0.0000/0.0001 | 0.0001/0.0001 | 0 | 0 | — | NO-BUDGET |
| syntax_initial_highlight_1k → `Document::open` scode-syntax/src/document.rs:867 + `highlight` :1142 | 12.3/11.0 | 19.8/13.0 | 27 | 390,080 | 30 (PRD 050 §8) | PASS |
| syntax_reparse_1char_1k → `reparse` document.rs:947 | 1.76/1.47 | 10.2/9.3 | 2.38 | 60,708 | 8 (PRD 100 §2) | FAIL (known, marginal) |
| syntax_register_pack → `Pack::compile` scode-syntax/src/pack.rs:195 + `register` :364 | 28.4/22.9 | 34.5/23.8 | 1,212 | 485,409 | 5 (PRD 050 §8) | FAIL (known) |
| index_100k_warm → `open_best` scode-index/src/lib.rs:354 + `wait_ready` | 312/262 | 512/327 | 934,601 | 171,417,288 | 2000 (PRD 090 §13) | PASS |
| quick_open_100k → `search_paths` scode-index/src/fff_engine.rs:925 | 5.88/5.44 | 9.5/14.7 | 3,558 | 11,658,031 | 50 (PRD 100 §2) | PASS |
| workspace_save_1mb → `write_atomic` scode-workspace/src/fs.rs:202 | 5.36/4.61 | 5.83/5.12 | 4 | 222 | 20 (PRD 090 §13) | PASS |
| workspace_detect_encoding_1mb → `detect` scode-workspace/src/encoding.rs:807 | 0.0021/0.0020 | 0.025/0.022 | 0 | 0 | 2 (PRD 090 §13) | PASS |
| lsp_client_overhead → `encode_frame` scode-lsp/src/transport.rs:337 | 0.0005/0.0005 | 0.0006/0.0006 | 12 | 2,452 | 5 (PRD 060 §9) | PASS |
| lsp_diagnostics_5k → `parse_publish_diagnostics` scode-lsp/src/features.rs:145 + `convert_diagnostics` :98-139 | 3.24/3.33 | 3.35/3.69 | 20,004 | 2,760,516 | 20 (PRD 100 §2) | PASS |

**Profile experiments** (one variable at a time; 2 `cargo run` + 3 interleaved rounds per saved binary, `uptime` per run; full 18-row tables in
`results.md` Tables 2–3). Geomean of min-p50-over-5-runs ratios (13 non-I/O rows) vs base min; only rows beating the base's quietest run are real:

| variant | geomean | real effects (5/5 runs) | binary | build `-j4` |
|---|---:|---|---:|---|
| `lto=fat` | 1.057 (= noise) | none | 13,674,864 B (−6.2 %) | 273 s |
| `-C target-cpu=x86-64-v3` | 1.056 (= noise) | `workspace_detect_encoding_1mb` 0.0020→0.0010 ms (0.49) | 14,337,112 B (−1.6 %) | 220 s |
| PGO (`llvm-tools-preview` installed in 7 s; trained on `--all`, 59,731 functions) | **0.954** | `lsp_diagnostics_5k` 3.24→2.13 ms (**−34 %**), `coords_batch_5k` 0.0164→0.0143 (−12 %); 0 on `register_pack` | 13,692,224 B (−6.1 %) | 284 + 248 s + 32 s train |
| `panic=abort` | 1.038 (= noise) | none | 13,608,784 B (−6.6 %) | 265 s |
`panic` stays `unwind`: PRD 030 §7 (030:209, bridge `catch_unwind` → `E_INTERNAL` + toast), §10 (030:250, crash hook → restore next launch),
ADR-0006:21; `catch_unwind` is live in 4 crates (scode-app ×4, scode-lsp client.rs ×1, scode-search pool.rs ×3); `abort` buys −6.6 % size, no time.
## 2. Opportunities, ranked by measured gain
| id | change | measured before → after | budget / invariant + guard | effort | rec |
|---|---|---|---|---|---|
| X1 | Idle after a 100k open: fff's background build keeps 2 threads at ~4.5 k wake-ups/s | probe-idle `untrusted sleep` 10 s: **9,809 wake-ups/s, 26 % CPU at 10 s after open**; 40/s, 0.1 % at 30 s (3 runs) | PRD 100 §2 "Idle CPU after 5 s: 0.1 % hard fail" **fails on 100k projects**; dependency (fff-search 0.12.0) cost | owner | DEFER: budget needs an "index complete" qualifier or pacing (ws-index) |
| X2 | Coalescer 10 ms `recv_timeout` tick → blocking `recv()` + `Wake` | scratch copy of the old loop: 99.0 → 0.1 wake-ups/s, 30 → 0 ms CPU per 10 s; **already merged in `c19c295`** (scode-index/src/lib.rs:262-268) — the post-merge app shows no such thread | exit on drop/disconnect; `SaveWatch.tla`, lib.rs watch tests | done | confirmed (no action) |
| X3 | Name spawned threads (scode-index lib.rs:262, fff_engine.rs, ignore_engine.rs, scode-app project.rs:413); surface `index.watch()` errors instead of `project.rs:460 .ok()` | none (fff names `fff-bg-*`; scode threads show as the process name, blocking attribution) | none | 10 lines | DO |
| X4 | PGO in release builds | −34 % `lsp_diagnostics_5k`, −12 % `coords_batch_5k`; nothing on `register_pack` (24.95 vs 22.4) or I/O rows | touched rows ≥ 5× under budget; harness-trained = upper bound; 030:261 "PGO/BOLT after M5" | pipeline | DEFER until a budget is missed; then train on the app |
| X5 | `x86-64-v3` floor | one win: `detect` −51 % (2.1 → 1.0 µs on a 2 ms budget); 16 rows within noise | excludes no-AVX2 CPUs (pre-Haswell Intel, pre-Excavator AMD) | config | DEFER (owner): runtime-dispatch `detect` instead if ever needed |
| X6 | `lto=fat` / `panic=abort` | no row faster beyond noise (−6.2 % / −6.6 % size; fat +24 % build); abort breaks 030 §7/§10 | — | config | NO / NO |
| X8 | `serde_json` `float_roundtrip` (Cargo.toml:84-86) | **harness needs it**: without it 5.1 % of ratio fields (`allocs_per_op`-like), 13.1 % of sqrt fields (`stddev`), 29.6 % of random f64 return 1 ULP off (0/200k for `ns/1e6` samples); cost 44 → 70 ns/float (+59 %) isolated, 0 on integer-only payloads (`lsp_diagnostics_5k` never reaches the float parser) | `BenchRecord` round-trip / `--compare` | 0 | DO keep; replace the comment with these numbers |
| X9 | ropey `simd` → `str_indices/simd` (SSE2 `__m128i` via stable `core::arch`, byte_chunk.rs:8-16) | `Rope::from_str` 10 MiB 14.7 → 12.6 ms (−15 %), `byte_to_char` 0.045 → 0.032 ms (−30 %) | baseline-safe | 0 | NO removal |
| X10 | Tier-3 interner `HashMap<(u64,u32),Token>` SipHash (diff.rs:78, 1641) | 14.3 → 2.6 ns/chunk; at ~1k chunks/side ≈ 0.02 ms of 2.89 ms diff = **≤1 %** | `verify_whole` + differential fuzz | 15 lines | NO |
| X11 | `convert_diagnostics` copies parsed `String`s into `Box<str>` (features.rs:98-139) | 20,004 allocs / 2.76 MB per op (4/diag); by-value convert saves ~2 | 20 ms budget at 3.3 ms | small | DEFER |
| X12 | `cancel_wait` polls a flag every 2 ms per in-flight LSP request (scode-app/src/features.rs:592) | 500 wake-ups/s per pending request (derived, unmeasured) | cancellation tests in features.rs | small | DEFER |
| X13 | `[profile.release]` lacks `strip = "debuginfo"` (PRD 030:259); `tracing` default features pull the `attributes` proc-macro, no `#[instrument]` in the tree | `--strip-debug` −56 KB (0.4 %; `debug` already off); `--strip-all` −1.4 MB but kills 030 §10 backtraces | — | 2 lines | DO |

Clean by grep (production code): diff.rs `format!` (11) only build `ScodeError` on cold paths; `Vec::new()` on measured paths only the one-time
block table (coords.rs:742); `Box<dyn Error>` only in the harness; locks = single-writer app mutex; `poll_events(0)` costs 0.22 ms/call with a 100k
project (1.4 % CPU at 60 Hz; 0.033 ms small per W29-bind → the 250 ms-cached `stats()` fold, ws-index); `poll_events(16 ms)` = 3 ms sleep slices
(poll.rs:882, 350 wake-ups/s) but the bridge passes 0 → no action. `#[inline]` audit unmeasured (no `cargo-asm`).
## 3. Floors reached
- Idle ≥30 s after open (post-merge source): **39.7–40.0 voluntary wake-ups/s, 0.1–0.15 % CPU over 14 threads** (3 runs); one thread, `comm`
  `debouncer` in `hrtimer_nanosleep`, 25 ms period = fff `DEBOUNCE_TIMEOUT/2` (background_watcher.rs:50,212; attribution by frequency, assumed);
  every scode/tokio/inotify thread measured 0 switches. "≈ 0 wake-ups/s" is unreachable while fff ticks. Profile floor = the ±10 % resolution.
- Startup (30 process runs, quiet, load 1.0–2.5; p50/p95): pre-main ≤ 10 ms; `register_all` first call 30.4/38.8 ms; `App::new` (incl.
  `register_all`, trust store, 2-worker tokio) 25.2/37.8 ms; `open_project` 3.3/4.6 ms; **fresh storage → `IndexReady{complete}` 292/353 ms**
  (100,001 files, Fff, persisted index 168 KB); first `quick_open` 14.5/26.9 ms (PRD 100 §2 20/50 PASS); reopen on the same storage 347/472 ms
  (the cache does not shorten the scan); VmHWM p50 110 MB. Budgets: "Warm start → interactive 80/150 ms" covers only process → `App::new`
  (~35/48 ms); `index_100k_warm` 2000 ms (090 §13) covers the scan (353 p95 = 18 %). **No budget exists for open → ready at 100k.**
## 4. For the owner (one line each)
1. Target-cpu: keep the `x86-64` baseline (no budgeted path gains from v3; `detect` −51 % is 1 µs on a 2 ms budget).
2. LTO: keep `lto = "thin"`, `codegen-units = 1` (fat: no speed change, −6 % size, +24 % build).
3. PGO: stay out of release builds before M5 (030:261); when adopted, train on the app, not the harness.
4. `panic = "unwind"` stays (030 §7/§10; 8 live `catch_unwind` sites; `abort` buys no time).
5. Features: keep `float_roundtrip` (harness needs it, 0 cost on integer LSP payloads) and `ropey/simd` (−15/−30 %, SSE2-safe); `tokio` is 6 used features, no `full`; trim `tracing` to `default-features = false, features = ["std"]`.
6. PRD 100 §2 idle line: amend to "Idle CPU (after 5 s, index complete) 0.0 % / 0.1 % hard fail" or add pacing for fff's post-open build (26 % CPU at 10 s, 100k files).
7. New PRD 100 §2 line: "Open 100k-file project → quick-open first results | p50 320 ms | p95 450 ms | release" (measured 306/380 ms).
8. PRD 030 §11 vs root `Cargo.toml`: add `strip = "debuginfo"` to `[profile.release]` (0.4 %; symbols stay for 030 §10 backtraces).
9. ADR-0010 follow-up: the persisted fff index (168 KB at 100k) does not make a reopen faster than a scan (347 vs 292 ms) — decide whether "warm index" is a product claim.

## 5. Probes — `research/probes/w29-xcut/` (README: one command per number; `results.md`: full 18-row tables; `probe-runs/`: raw logs)
`probe-idle` (wake-ups/CPU per setup × poll regime + coalescer scratch copy), `probe-startup` (phase JSON per process), `probe-sjson`
(`float_roundtrip` A/B with no scode crate in the graph — `scode-lsp`'s workspace `serde_json` re-enables the feature via unification, defeating a
first A/B), `probe-ropey` (`simd` A/B, same reason), `probe-interner` (three hashers), `scripts/` (`exp.sh`, `pgo.sh`, `interleave.sh`, `cmp.py`,
`mkresults.py`). No `target/`, no fixture > 1 MB; scratch under `$HOME/cache/w29-xcut/`.
hc send t5g 'w29-xcut: DONE 3/5/4 PGO -34% lsp_diagnostics_5k (3.24->2.13 ms) and x86-64-v3 -51% encoding detect, both far under budget; 100k open burns 26% CPU for 10-30 s and idles at 40 wake-ups/s from the fff debouncer tick'
