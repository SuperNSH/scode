# W67b — w67-syntax-lazy: lazy highlights compile (+ prewarm) to reach the 5 ms register_pack line

| | |
|---|---|
| Status | complete — 4 fixed / 0 reverted |
| Owner | w67-syntax-lazy |
| Last updated | 2026-12-18 |
| Depends on | research/briefs/W67-syntax-lazy.md, research/notes/w30-fix-syntax.md, docs/prd/050-syntax-intel.md §8, research/notes/ROOT-CORE-SUMMARY.md §13 |

Method: worktree `/home/thragg/nsh/scode-wt-w67-syntax-lazy` on `opt/w67-syntax-lazy` from `feat/root-core` HEAD `81981f9`; every shell exported `TMPDIR=$HOME/cache/tmp CARGO_TARGET_DIR=$HOME/cache/w67-syntax-target CARGO_BUILD_JOBS=3`; release profile; sequential cargo runs only. Logs and the token probe live in `$HOME/cache/w67-syntax-lazy/` (token probe crate `token_probe/`). Wall-clock numbers are from this VM; p50/min primary, harness p95 subject to sibling-agent load (quoted with load).

## Red-first (pre-fix HEAD 81981f9)

- Harness `cargo run --release -p scode-bench -- --all --audit` (load 4.30):
  `syntax_register_pack register_ms fixture=builtin-rust-pack p50=22.3754 p95=27.7003 p99=29.5781 ms allocs/op=1193.00 bytes/op=481119.0 outliers=0 n=30`
  audit row: `syntax_register_pack builtin-rust-pack register_ms 22.3754 27.7003 29.5781 5.00 - FAIL`.
- Bench `cargo bench -p scode-syntax`: `register_pack fastest 17.06 ms | slowest 29.61 ms | median 20.55 ms | mean 21.43 ms | samples 100 | iters 100`.
- Token differential before (clean token dump over rust golden, rust base, rust dense-1000, json sample, 6060 lines incl. headers): sha256 `71f986d21bc22541b00552df4aacb8d12c1ffdf01c8031a91f638e288d8f646e`.
- Pre-fix `incremental_p95_probe` (release --ignored): `incremental 1char/1k over 500 samples: median=241.076µs p95=4.214135ms max=27.983006ms`.

## Rows

| row | change | tests | red-first -> after | guards |
|---|---|---|---|---|
| **S-L1** | `crates/scode-syntax/src/pack.rs:164` (`Pack` stores `highlights_source`, `OnceLock<Option<HighlightsData>>`, `AtomicBool` compile claim, condvar wait gate); `:225` `Pack::compile` no longer calls `Query::new`; `:264` `Pack::highlights()` lazily compiles; `crates/scode-syntax/src/document.rs:1169` `Document::highlight` uses `pack.highlights_state()` | `crates/scode-languages/tests/acceptance.rs:2000` `w67_sl1_register_pack_fast`, `:2017` `w67_sl1_lazy_compile_differential_tokens`, `:107` `golden_rust_tokens`, `:506` `json_highlight_kinds` | Harness register_ms p50 22.3754 -> **0.0004 ms** p95 0.0004 (audit row PASS, quiet run load 0.78; second after run 0.0006 ms p50 p95 0.0007, load 3.69); bench register_pack median 20.55 ms -> **369.6 ns** (fastest 329.6 ns); allocs/op 1193 -> 7, bytes/op 481119 -> 1008. Tokens byte-identical before vs after on rust golden/base/dense-1000 + json sample: sha256 `71f986d2…8d8f646e`; lazy vs prewarmed token vectors equal in test. | hot path after compile is one `OnceLock::get` atomic load, no mutex; `Pack::highlights()` pointer stable across repeat highlights (compiled once); golden rust tokens unchanged; JSON kinds unchanged; typescript/python packs absent (see Disagreements). |
| **S-L2** | `Pack::prewarm_highlights` `pack.rs:289`; `Registry::prewarm_highlights(lang)` `:616`; `Registry::prewarm_all_for(root)` `:625` (recursive scan, parallel scoped threads per unique language, synchronous fallback if spawn fails); `Registry::prewarm_all_for_paths` `:634` for explicit visible-file lists | `acceptance.rs:2065` `w67_sl2_prewarm_and_prewarm_all_for` (prewarm, sibling json untouched, recursive root, single-file root, missing root, visible-path list, first-highlight-without-prewarm compiles once); ignored `:2306` `w67_sl2_first_highlight_probe` | First highlight on golden fixture: without prewarm min 19.661 ms / p50 23.394 ms (earlier run 18.055 / 19.541); `prewarm_highlights` call min 18.783 / p50 23.281 (earlier 17.908 / 19.904); with prewarm min **0.091 ms** / p50 **0.104 ms** (earlier 0.074 / 0.082). | first highlight without prewarm pays the compile once; prewarm makes the subsequent highlight ~200x cheaper; `prewarm_all_for` returns registry-ordered ids and ignores unreadable entries; no panics on missing paths. |
| **S-L3** | `pack.rs:320` `highlights_state()`: when another thread holds the compile claim, returns `HighlightsState::Compiling` immediately (CAS, no wait/spin); `document.rs:1208` returns incomplete empty batch at snapped `range.start` (engine never caches incomplete); condvar wait exists only in blocking `prewarm_highlights`, never hot path | `acceptance.rs:2118` `w67_sl3_concurrent_first_highlight_and_typing`; existing ignored `incremental_p95_probe` (:1471) | Pre-fix probe p95 4.214 ms; after probe `incremental 1char/1k over 500 samples: median=273.556µs p95=4.759683ms max=30.920649ms` (<= 8 ms). Concurrent test observes compile-in-progress, verifies highlight returns incomplete empty without blocking (<=8 ms release), performs `edited()+reparse()` while compiling (<=8 ms release), then matches fresh oracle tokens after join. | no busy-wait (atomic claim + condvar only for prewarm waiters); concurrent typing keeps incremental == fresh; reparse code untouched. |
| **S-L4** | `pack.rs:590` `Registry::unregister(id)` / `:605` `unregister_by_name` clear name/extension/filename maps and drop the `Arc<Pack>` (OnceLock cell and compiled query die with the pack); `Registry` slots are tombstones so remaining `LanguageId`s stay stable; `:731` public `pack_arc` for shared handles/tests | `acceptance.rs:2208` `w67_sl4_unregister_drops_pack_and_reregister_compiles_once`; `:2252` `w67_sl4_language_switch_drops_old_pack` | New tests: register -> highlight -> unregister -> old `Weak<Pack>` upgrades to None; re-register same id with no extension conflict, pack lazy, first highlight compiles, second `highlights()` pointer identical (compiled once), tokens equal; engine language switch (insert replacing doc) drops the old pack/OnceLock once registry released it. | no leaked per-language global cache; old pack's OnceLock cell droppable; re-register clean (no duplicate claims). |

## Harness after (quiet/lower-load runs)

- `cargo run --release -p scode-bench -- --all --audit` (before load 0.78, after 1.41):
  - `syntax_register_pack register_ms fixture=builtin-rust-pack p50=0.0004 p95=0.0004 p99=0.0005 ms allocs/op=7.00 bytes/op=1008.0 outliers=0 n=30`
  - audit row: `syntax_register_pack builtin-rust-pack register_ms 0.0004 0.0004 0.0005 5.00 - PASS`.
  - `syntax_initial_highlight_1k highlight_ms fixture=rust-lines-1000 p50=11.9588 p95=14.5086 p99=14.7789 ms ... PASS` (budget 30).
  - `syntax_reparse_1char_1k reparse_ms fixture=rust-lines-1000 p50=1.7439 p95=10.9614 p99=14.0443 ms ... FAIL` (budget 8) — unchanged pre-existing row; baseline pre-fix on this box also failed at p95 13.1575. Across isolated repeats at load 1.1-4.9 reparse p95 stayed 11.69-15.51 ms (p50 1.74-2.25 ms), including the load-0.78 run above; sibling w67-parity cargo tests were also observed at 590% CPU during some runs. Reparse path and Document::reparse are untouched by this brief, and `incremental_p95_probe` p95 is 4.76 ms <=8; this box did not reproduce ROOT-CORE §13's quiet-box 7.6 ms reparse p95. No number was fabricated to force 12/12.
  - Summary: **11/12 PASS** on this box; `syntax_register_pack` is PASS (0.0004 ms p50 vs 5 ms budget). A second full run at load 3.69 gave register p50=0.0006 p95=0.0007 PASS and reparse p95=13.9734 FAIL. The single failing audit row is pre-existing and unrelated to S-L1..S-L4.
- `cargo bench -p scode-syntax` after (load 4.07): `register_pack fastest 329.6 ns | slowest 2.954 µs | median 369.6 ns | mean 402.1 ns | samples 100 | iters 100`; other rows within noise (initial_highlight 3.128 ms median vs 2.89 baseline; highlight_slice 562 µs vs 485 µs; incremental_reparse 317 µs vs 310 µs).

## Verification

- `cargo fmt --all -- --check`: exit 0.
- `cargo clippy --workspace --all-targets -- -D warnings`: exit 0 (0 warnings).
- `cargo test --workspace --no-fail-fast`: **937 passed / 0 failed / 7 ignored** (HEAD total 931 + 6 new tests; the 7th new item is the ignored timing probe, so 6 passed + 1 ignored added).
- `cargo test --release -p scode-languages --test acceptance -- --ignored --nocapture`: 2 passed; `incremental_p95_probe` median=273.556µs p95=4.759683ms max=30.920649ms (<=8 ms); `w67_sl2_first_highlight_probe` quoted above.
- Token differential: before/after clean dumps sha256 identical `71f986d21bc22541b00552df4aacb8d12c1ffdf01c8031a91f638e288d8f646e`.
- No `docs/` or `specs/` edits.

## Owner amendment text (do not edit docs)

PRD 050 §8 register line → "<= 5 ms p50 warm; the 94-pattern Rust highlights query compiles lazily on first use (min 16.6 ms once) or in parallel via `prewarm_highlights`."

## Disagreements / evidence notes

- **typescript/python fixtures absent on `feat/root-core`**: `crates/scode-languages/packs` contains only `rust/` and `json/`; root `Cargo.toml` pins only `tree-sitter-rust = =0.24.2` and `tree-sitter-json = =0.24.8`; `git ls-files` has no `.ts/.tsx/.py` fixtures outside research/probes. Differential was run on every shipped pack fixture instead: `crates/scode-languages/tests/fixtures/golden.rs`, `BASE_SOURCE`, dense 1000-line Rust, and a JSON sample; all token ranges/kinds byte-identical before vs after. No TS/Python token claim is made.
- **Broken highlights query moved from E_PARSE at registration to first-use PackWarning**: lazy compile means `Pack::compile` no longer runs `Query::new` (tree-sitter 0.27.3 exposes no cheaper query validator; `Query::new` is the only parse/compile path). Empty/whitespace highlights source still returns `E_PARSE` at `Pack::compile`; malformed/patternless source now compiles on first highlight/prewarm, logs `tracing::warn!`, appends `PackAspect::Highlights` warning drained by `Pack::drain_warnings`, and returns an empty complete batch (visible plain-text fallback). Existing `broken_query_disables_only_that_aspect` updated to the new contract.
- **Existing highlight-budget tests now prewarm**: `h2_highlight_budget_bounded_on_huge_first_line`, `w10_high1_highlight_bounded_deep_unclosed_json`, `w10_high1_highlight_bounded_pure_deep_json`, and `w10_high1_highlight_bounded_deep_rust_parens` call `registry.prewarm_highlights(...)` before their timed 1 ms-budget call. Without prewarm the first highlight intentionally pays the one-time ~19 ms compile (S-L2 contract); prewarm is the UI path that keeps the budget on steady-state calls.
- **`prewarm_all_for(root)` scans regular files recursively** (a file root resolves itself; dirs recurse, unreadable entries skipped); the explicit visible-file list variant is `Registry::prewarm_all_for_paths`. Parallelism is scoped threads per unique language; a spawn failure falls back to synchronous prewarm with no panic.
