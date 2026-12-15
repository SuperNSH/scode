# W34 — fix brief w34-fix-syntax-ws-search: W33 findings F1-F8 (syntax / ws-index / search)

| | |
|---|---|
| Status | complete — 8 fixed / 0 reverted (F2 red-first on the W30 parent is impossible; see Disagreements) |
| Owner | w34-fix-syntax-ws-search |
| Last updated | 2026-12-15 |
| Depends on | `research/briefs/W34-fix-syntax-ws-search.md`, `research/notes/w33-review-syntax-ws-search.md` |

Baseline on HEAD `280b119` (own run): workspace 701 passed / 0 failed / 5 ignored. Final: **710 / 0 / 5 = 701 + 9 new tests**.

## Findings

| row | fix file:line | test file:line | red assertion quoted (pre-fix) | before -> after numbers (load noted) |
|---|---|---|---|---|
| F1 S-O3 proof | `crates/scode-languages/tests/acceptance.rs:1663` HC-style helper, `:1710` test replaces `w30_o3` | same `:1710` | on `c19c295` scratch: `w34_o3 pack min=20.484ms must beat hc-style min=20.430ms by >= 1.0ms` (load 6.85) | HEAD same-run interleaved x11: pack 16.858 / direct 16.773 / HC-style 18.558ms, diff 1.70ms (runs: 16.995/16.979/18.552 load 7.45; 16.651/16.488/18.225); ceiling 60ms |
| F2 S-O2 proof | `crates/scode-languages/tests/acceptance.rs:1827` relabeled characterization; app guard `crates/scode-app/src/features.rs:1767` (test only) | `:1827`, `features.rs:1767` | none obtainable on `c19c295`: app test passes there (`1 passed`) because `App::highlight` forwards the caller range unchanged (see Disagreements) | HEAD: 1-char edit in 1000-line file, requested range 1000B <= 2x500B viewport, `next_from=end`, tokens inside range, parse_count 2 (incremental, no reopen), tokens == fresh oracle |
| F3 watch shutdown race | `crates/scode-index/src/fff_engine.rs:334` `register_watch_staged` (recheck before register + unregister after), wired at `:835` `ensure_watch_subscription` | `crates/scode-index/src/fff_engine.rs:1474` | pre-helper: `E0425 cannot find function register_watch_staged` x3; intermediate helper without recheck: `shutdown during wait must cancel registration: 7` (Ok returned, register called) | after: shutdown during wait -> `E_CANCELLED`, register_calls=0; shutdown during register -> id unregistered, `E_CANCELLED`; `close()`/shutdown_watches cannot be raced past both checks |
| F8 retry proof | same seam `fff_engine.rs:334` used by production `FileIndex::watch` path | `fff_engine.rs:1524` seam transient test, `:1561` public-API `watch()` test; existing retry unit test kept | pre-helper compile red as F3 (helper absent on merge parent, same class as W33 F8 `E0425`) | after: wait-not-ready then transient register failure -> Ok(42) in 2 attempts, waits>=2, <2s; real `index.watch()` without `wait_ready` succeeds <15s budget (0.30s suite) |
| F4 lazy warnings invisible | `crates/scode-syntax/src/pack.rs:289` `tracing::warn!` at first lazy compile (+ `crates/scode-syntax/Cargo.toml` tracing dep, std feature) | `crates/scode-syntax/src/pack.rs:651` capturing-subscriber test | `assertion left == right failed: broken folds warning must be logged exactly once at first use: [] left: 0 right: 1` | after: exactly 1 log event across two `folds()` calls, `drain_warnings` still yields 1; broken aspect disabled as before |
| F5 mid-char clip | `crates/scode-syntax/src/document.rs:1187` snap requested range outward (start floor / end ceil); `:1310` incomplete clip end floors to `next_from` boundary | `crates/scode-languages/tests/acceptance.rs:1543` (reviewer `syntax-edges` cases + 4095-byte crab slicing) | `token start 42 is not a char boundary for range 42..61: EditorToken { range: ByteRange { start: 42, end: 51 }, kind: String }` | after: every token start/end is a char boundary; tokens == clip-merge(full, snapped range) for crab+1/+2/+3, e-acute cases; tiny-budget slicing concatenates to full |
| F6 on_file_done after cancel | `crates/scode-search/src/text.rs:1212` disk `emit_file` recheck, `text.rs:1731` slice recheck, `crates/scode-search/src/structural.rs:1079` structural recheck (all return/stop without done) | `text.rs:2096` disk, `text.rs:2124` slice, `structural.rs:1469` structural (reviewer `search-order` pattern) | disk: `left: 5 right: 4`; slice: `left: 1 right: 0`; structural: `assertion failed: !continued` | after: disk done_calls=4 (5th suppressed, cancelled report), slice done_calls=0 cancelled, structural emit returns false with done_calls=0; semantics identical across paths |
| F7 probe compile | `research/probes/w29-perf-search/src/main.rs:233,312,336,358` by-reference `on_match` + clone into collectors | probe build/run (no test added) | `cargo build --release` pre-fix: 4x `error[E0053]: method on_match has an incompatible type for trait`, exit 101 | after: `cargo build --release` exit 0; probe binary runs to `DONE` exit 0 in 9s on default fixtures (2k/300 files) |

## Harness / probes before-after

- F1 is the only perf-proof row: same-run interleaved mins above (HEAD pack/direct ~16.5-17.0ms vs HC-style ~18.2-18.6ms, load 7.45 first run); parent `c19c295` pack 20.484 vs HC-style 20.430 (load 6.85) is the red. No production code changed for F1.
- `cargo run --release -p scode-bench -- --scenario syntax_initial_highlight_1k` x2 after: p50 11.667ms (load 4.06) and 10.330ms (load 2.70), allocs/op 27, vs 30.0ms audit budget (`crates/scode-bench/src/audit.rs:81`); F5 snap is O(1) range-end work, no harness row regressed.
- F7 probe (built against main-checkout path deps per its `Cargo.toml`): build exit 0, full default run `DONE`; README's `W29_TREE100K=1` gated command not run (task env overrides its target dir; see Disagreements).
- F3/F4/F6/F8 change no hot-path work per call (one atomic load per watch attempt / per file emit / per lazy compile); no harness gain claimed.

## Fuzz and guard suites (all after, 0 failures)

- Crate suites `--all-targets` (syntax, languages, index, search, app): 299 passed / 0 failed / 4 ignored.
- `--ignored`: languages `incremental_p95_probe` release PASS (median 173.443us, p95 3.350ms); index TTL end-to-end PASS, rss 200k delta 43.3MiB < 80MiB PASS; app `real_rust_analyzer...` PASS (first diagnostics 1.545s).
- Differential fuzz >=60s each: syntax `incremental_equals_full_after_100_random_edits` PROPTEST_CASES=1000 release 60.82s 0 fail; ws-index `conflict_props` 100000 debug 76.53s + `scorer_agrees_with_reference_subsequence` 100000 debug 9.76s 0 fail; search `cancel_props` 30000 debug 69.69s 0 fail + `rg_parity_five_queries_two_corpora` PASS.
- `cargo clippy --workspace --all-targets -- -D warnings` exit 0; `cargo fmt --all -- --check` exit 0; workspace 710/0/5 (above). Zero new code comments added (doc comments edited only where behavior changed).

## For the owner

1. PRD 050 section 4, highlight step: amend clip contract to "highlight snaps the requested range outward to char boundaries (incomplete batches clip the end down to the boundary at or before `next_from`), so every emitted token range is sliceable at both ends".
2. PRD 050 section 9 / pack warnings: amend to "a broken lazy folds/brackets query is logged with `tracing::warn!` at first use and remains available via `Pack::drain_warnings`; `register_all` compile warnings stay empty for lazy aspects". No budget numbers move (60ms is a test ceiling only, ~3.5x the 17ms same-run floor).
3. `on_file_done` trait docs already state the fixed semantics (no doc amendment needed); the slice/disk/structural impls now match them.
4. Proof hygiene (F1/F2/F8): keep same-run comparative assertions (direct vs HC-style, margin 1.0ms under a 1.56-1.70ms measured diff) instead of absolute timing bounds that pass pre-fix on a quieter box; characterization tests must say so in their names.
5. Committed probes keep absolute `/home/thragg/nsh/scode` path deps (W29-common design); no new root pins — `tracing` was already workspace-pinned (root `Cargo.lock` gains only the `scode-syntax -> tracing` edge; probe lock drops stale `tree-sitter-highlight`).

## Disagreements, with evidence

1. **F2 cannot be red on the W30 merge parent.** The new app test passes on `c19c295` (scratch export, `w34_highlight_after_one_char_edit_requests_viewport_only ... ok`): `App::highlight` at `crates/scode-app/src/features.rs:648` forwards the caller range unchanged there and at HEAD, and `document_edited` pending-edit recording predates W30. The test therefore guards the caller contract against future range-expanding changes; it is not a W30 regression proof, and `w30_o2` is relabeled characterization accordingly. Counted fixed for the relabel + guard.
2. **F3/F8 parent red is compile-level.** `register_watch_staged` does not exist on the merge parent (`E0425` x3, quoted above — the same class W33 recorded for F8); the assertion-level red (`Ok(7)` despite shutdown during wait) was obtained with the seam implemented without rechecks, then fixed. The staged seam is the production path (`FileIndex::watch -> ensure_watch_subscription -> register_watch_staged`), which is the smallest public-API-adjacent injection point without a new dependency.
3. **F4 app surfacing:** no generic `Notice`-type `AppEvent` exists in `crates/scode-app/src/types.rs` (only typed events; `SessionRestored.notice` is a field), so per the brief fallback the warnings are logged at first use in `scode-syntax`. `App::new` still discards `register_all` warnings (`crates/scode-app/src/lib.rs:163`, outside this brief's app scope); a future `Notice` event would be new API surface for the owner to approve.
4. **F5 incomplete batches snap the clip end down, not outward:** outward (ceil) would duplicate the straddling token across slice calls and break concatenation-to-full; flooring preserves slicing equivalence (pinned by the 4095-byte crab slicing case) while complete batches snap outward as briefed.
5. **F7 README command env:** the README pins `CARGO_TARGET_DIR=$HOME/cache/perf-shared`; task instructions require `$HOME/cache/w34-fix-syntax-ws-search-target` in every shell, so the probe was built/run with the task env (build exit 0, run DONE). The gated `W29_TREE100K=1` variant was not run.
6. **F1 margin:** W33's actual-`HighlightConfiguration` same-run margin was 1.695ms (19.049 vs 17.354); the test simulates HC-style two-query compile without re-adding the removed `tree-sitter-highlight` dep and asserts >= 1.0ms against a measured simulation diff of 1.56-1.70ms, plus the 60ms ceiling.
