# W33 — independent audit of W30 performance changes (syntax / ws-index / search)

| Status | complete — re-proven, probed, re-measured on HEAD 4c9fbb8 |
| Owner | w33-review-syntax-ws-search |
| Last updated | 2026-12-15 |
| Depends on | `research/notes/w29-perf-syntax.md`, `w30-fix-syntax.md`, `w29-perf-ws-index.md`, `w30-fix-ws-index.md`, `w29-perf-search.md`, `w30-fix-search.md`, `research/notes/ROOT-CORE-SUMMARY.md` §12 |

**Verdict: CHANGES NEEDED — 0 critical / 0 high / 3 medium / 5 low.** No wrong-result or lost-wake defect reproduced; the changes themselves hold up under attack (see guards). The mediums are void regression proofs (2) and one shutdown-ordering flaw in the new watch retry.

## Findings

| id | sev | crate | file:line | what | reproducer (command → observed) | invariant | proposed fix |
|---|---|---|---|---|---|---|---|
| F1 | medium | scode-syntax | `crates/scode-languages/tests/acceptance.rs:1567` | Shipped S-O3 timing test passes on pre-fix code: bound 19.0ms does not discriminate | base `c19c295` + copied acceptance (adapted) `cargo test --release w30_o3` → `min=17.836ms PASS` (W30 red quoted 19.267) | red-first proof per row | compare direct vs HighlightConfiguration compile in one run, or bound below both floors with load guard |
| F2 | medium | scode-syntax | `crates/scode-languages/tests/acceptance.rs:1651` | Shipped S-O2 test passes pre-fix (block highlight code unchanged; red was a temporary full-range variant, disclosed in W30 note) | base `c19c295` → `w30_o2 block median=0.342ms ok` | red-first proof per row | relabel as characterization guard, not a regression proof |
| F3 | medium | scode-index | `crates/scode-index/src/fff_engine.rs:833` | Watch retry checks shutdown only at loop top (`:313`); shutdown during the ≤5s `wait_for_watcher` slice is not rechecked before `picker.watch()` registers (:840), racing `close()` | `sed -n '302,330p;792,845p' crates/scode-index/src/fff_engine.rs` — no shutdown check between wait and watch; injected test (:1385) never cancels mid-attempt | shutdown cancels registration between slices (W30 claim) | recheck `shutdown` after wait, before `watch()`; cover with mid-attempt cancel injection |
| F4 | low | scode-syntax | `crates/scode-syntax/src/pack.rs:299` | Lazy folds/brackets warnings moved from `Pack::compile` return to `drain_warnings`, which has zero production callers (grep); app already discarded `register_all` warnings (`crates/scode-app/src/lib.rs:163`), so only API consumers lose them | `grep -rn drain_warnings crates/` → only tests + pack.rs; probe `syntax-lazy` shows warnings exist only after first use | broken aspect must surface a warning | wire a drain into first-use/app poll, or restore compile-time warnings for packs with queries present |
| F5 | low | scode-syntax | `crates/scode-syntax/src/document.rs:1142` | Highlight clips tokens to a range starting inside a multi-byte char, emitting token start mid-char (pre-existing; S-O2 promotes 4KiB-block caller ranges whose starts can split a char) | probe `syntax-edges` → `start-inside-crab2 first-token start=43 char_boundary=false` (still clip-merge equal) | token ranges are editor-sliceable | align range start/end to char boundaries in `highlight`, or document + align in caller |
| F6 | low | scode-search | `crates/scode-search/src/text.rs:1174` | Disk-path `emit_file` calls `on_file_done` after the loop without rechecking cancel, so cancel inside the final `on_match` still fires done; slice path suppresses it (also `structural.rs:1050`) | probe `search-order` → `OBSERVE cancel-on-final-match-of-file disk-path done_calls=5`; `slice-cancel-mid-file done=0` | on_file_done not called after cancel (trait doc) | recheck cancel before done in both emit_file impls, or document the exception |
| F7 | low | scode-search | `research/probes/w29-perf-search/src/main.rs:233` | Committed W29 search probe no longer compiles (by-value `on_match` ×4, disclosed in W30 note, still unfixed at HEAD) | `cargo build --release --manifest-path research/probes/w29-perf-search/Cargo.toml` → `E0053` ×4 exit 101 | W29 probe README command must run | update the four sink signatures in the committed probe (owner follow-up, outside this brief's write scope) |
| F8 | low | scode-index | `crates/scode-index/src/fff_engine.rs:1385` | Watch-retry regression test is white-box on the new helper: does not compile on the merge parent, so no assertion-level red is re-runnable | base `00c15e27` + copied test → `E0425 retry_watch_registration not found` ×3 | red-first proof per row | add a public-API injection seam test (transient watcher failure → watch() eventually Ok) |

## Beyond-row behaviour changes (step 1 inventory)

- syntax: `Pack.folds`/`brackets` pub fields replaced by private sources + `folds()`/`brackets()` accessors (API break); `Pack::compile` warnings always empty for lazy aspects; `tree-sitter-highlight` dep removed from `scode-syntax` (root pin dropped in `207e885`); new `Document::reparse_skip_changed_ranges` (`document.rs:955`); `ensure_syntax` reopen only on `Err` (`features.rs:81`).
- ws-index: internal `RawWatchItem::Wake` on the watch channel — a Wake in the 75ms coalesce window discards the pending batch (handle already dropped, so consumer-invisible); fff watch budget 5s→15s total in 5s slices with backoff, retryable includes all `FileSystemWatch` errors; `record_open` defers counts+picker score to a new flush thread (`track_access` still synchronous), `search_paths` waits ≤2ms for pending flushes; non-UTF-8 path component falls back to whole-path lossy matching.
- search: `TextQuery::validate()` now returns `CompiledTextQuery` and always builds the range regex (validate-only stricter in exotic compiled-size cases; search-entry behaviour unchanged — hunted in probe `search-bundle`); `MatchSink`/`StructuralSink::on_match` by-reference (retaining sinks clone); `Utf16Mapper::line_start` now `&mut` (pub(crate)); new `search_slice_compiled` takes `max_results` per call; thread-local `Searcher` retains grep buffers per thread; prefilter `read_capped(None)` adds one `metadata()` stat per file.

## Red-proof results (step 2, merge first parents, scratch worktree, removed after)

- syntax `w30_error_edit_highlight_does_not_reopen_syntax` (app): RED pre-fix — `left: 1 right: 2` on parse_count, exactly as quoted.
- syntax `w30_o2_changed_block_highlight...`: PASS pre-fix (median 0.342ms) — see F2.
- syntax `w30_o3_highlights_only_compile_fast`: PASS pre-fix (min 17.836ms < 19.0) — see F1.
- syntax `w30_o4_full_compile_fast`: RED pre-fix — `min=22.421ms > 19.0ms`.
- syntax `w30_o5_clean_reparse_discarding_ranges_fast`: RED pre-fix (adapted `reparse_skip→reparse`) — `min=0.879ms > 0.80ms`.
- syntax `w30_o5_skip_changed_ranges_matches_requested_tree`: PASS pre-fix (adapted) — equivalence guard, paired proof is o5-fast.
- syntax `broken_query_disables_only_that_aspect` (adjusted): does not compile pre-fix (new `folds()`/`drain_warnings` APIs); lazy behaviour verified on HEAD by probe `syntax-lazy` (all PASS incl. 16-thread concurrent first use, exactly 2 drained warnings).
- ws `ignore_set_pattern_pass_allocates_nothing_per_path`: RED pre-fix — `allocations per 101101-path pass: 815433 left: 815433 right: 0`, identical to note.
- ws `ignore_watch_threads_block_when_idle_and_exit_on_drop`: RED pre-fix — `voluntary context switches over 2s ... : 235` (note 237).
- ws `ignore_set_matches_string_oracle_on_differential_fixtures`: PASS pre-fix — equivalence guard; alloc test above is the O1 proof.
- ws `record_open_does_not_block_on_picker_read_lock`: RED pre-fix (retry test stubbed in scratch) — `record_open blocked on the picker lock held by a reader`.
- ws `watch_registration_retries_transient_failure_with_backoff`: compile-fail pre-fix (E0425) — see F8.
- search `o1_o5_sweep_bytes_beat_bound`: RED pre-fix — `allocated 153950534 bytes (bound 6000000)`.
- search `o2_absent_slice_bytes_beat_bound`: RED pre-fix — `allocated 2189374 bytes (bound 1200000)`.
- search `o2_utf16_ranges_match_reference`: PASS pre-fix — equivalence guard, paired proof is o2-bytes.
- search `o3_regex_slice_compile_allocs_beat_bound`: RED pre-fix — `allocated 301500 times (bound 200000)`.
- search `o6_emit_allocs_beat_bound`: RED pre-fix (sink signature adapted in scratch) — `allocated 40148 times (bound 25000)`.
- search `o7_structural_langfilter_allocs_beat_bound`: RED pre-fix — `allocated 16249 times (bound 14000)`.
- search `utf16_mapper_offsets_match_reference_forward_and_backward`: PASS pre-fix — equivalence guard.
- search `lang_filter_extension_matches_case_insensitively`: PASS pre-fix — semantics guard, paired proof is o7-allocs.
- search `prefilter_first_send_waits_only_for_first_subchunk`: RED pre-fix in debug (its calibrated profile) — `first prefilter send after 391.194006ms (bound 80ms)`; passes pre-fix in release on this box (absolute timing bound, load-sensitive).

## Guards (step 4)

- Crate suites `--all-targets` (syntax, languages, workspace, index, search, app): 405 passed / 0 failed / 4 ignored, 23 targets, exit 0 (`logs/crate-suites.log`). First attempt hit ENOSPC (disk 503G 100% from stale `$HOME/cache/*-target`); freed 59G by deleting 8 completed-wave target caches, reran clean.
- `--ignored`: languages `incremental_p95_probe` release PASS (median 194.666µs, p95 5.608ms, load ~11); index 2 PASS (rss, stats-TTL); app `real_rust_analyzer...` PASS (first diagnostics 2.444s); syntax/workspace/search have no ignored tests. Divan benches reject `--ignored`, so bench targets were excluded on rerun (exit 0).
- Differential fuzz ≥120s each: syntax 14 rounds × (proptest 100-edit incremental≡fresh + app 200-sequence fresh-oracle), 133s, 0 fail. ws-index `conflict_props` PROPTEST_CASES=100000 98.43s + `scorer_agrees...` 100000 12.97s + extra 20k round = 130s, 0 fail (first loop used `--exact` wrongly and ran 0 tests — kept as `logs/ws-fuzz-invalid-exact.log`, reran correctly). search rg-differential (own probe, seed 7): 60000 episodes vs `rg --json -F` sorted line sets, 179.9s, 0 mismatches; plus `cancel_props` 3×2000-case seed rounds and `rg_parity` PASS (43s).
- Workspace once: `cargo test --workspace --no-fail-fast` → 701 passed / 0 failed / 5 ignored at HEAD `4c9fbb8`, exit 0 (brief expected 700 at `207e885`; `crates/` unchanged since, +1 is baseline counting — no failures either way). `cargo clippy --workspace --all-targets -- -D warnings` exit 0; `cargo fmt --all -- --check` exit 0. TLC skipped: no spec-relevant behaviour changed (ordered emission, cancel-drop-stale, and 75ms coalescing invariants probed intact).
- Attack probes (step 3, `probe/` modes, logs in `logs/`): syntax-edges all clip-merge PASS (empty/reversed/past-EOF/mid-token/block-boundary; mid-char observation = F5); syntax-lazy all PASS; ignoreset-fuzz 2×122100 checks vs string oracle, 0 mismatches (incl. café, emoji, backslash, non-UTF8); search-edges all PASS (CRLF/CR-only/invalid-UTF8/EOF/100k-line vs reference ranges, searcher reuse same-thread); search-bundle case table all PASS (smart/sensitive/insensitive × literal/regex/whole-word/hex/class, bundle reuse per-call max); search-order PASS (prefilter order workers=1 over 1500 files, cancel/stop mid-stream, slice cancel); watch-restart PASS (drop + rapid rewatch ×5 + drop-during-window). Blocking-recv wake-before-sleep is channel-queued; drop-while-blocked is impossible by borrow (recv takes `&self`).

## Re-measured numbers (step 5, W29 probes; load 1-min noted per run)

- syntax probe as-is on HEAD (load 8.05→7.15, p95 untrusted): `reg_pack_compile_full` p50 18.501ms / min 17.280ms / 911 allocs (W30 after: probe min 16.318ms, pre-fix 21.552ms — gain reproduces; same-run HC min 19.049 vs direct 17.354). `hl_changed_block4k_after_reparse` p50 0.769ms / min 0.697ms vs `hl_full_after_reparse` p50 5.040ms (W30: 0.795ms block) — reproduces.
- ws probe copy (`ignoreset`, `idle-ignore-watch`; load ~11.3→10.3): patterns pass p50 44.720ms / min 42.780ms / 0 allocs / 0 B over 101101 paths (W30 after 48.055ms/0/0; pre-fix 86.630ms/518610/38.4MB) — reproduces. Idle ignore-watch voluntary delta 1/10s (W30 after 1; pre-fix 1180) — reproduces.
- search probe: as-is fails E0053 (F7); adapted copy in scratch (sink signatures only) load ~9.7→11.4: `slice_absent_5mb` p50 0.3809ms / min 0.3434ms / 119 allocs / 13369B (W30 after 0.429–0.545ms, counts identical). `compile_slice_regex_small_total` p50 2.8425ms / min 2.7221ms / 7603 allocs / 1794254B (W30 after 2.801–3.208ms, counts identical) — both reproduce exactly.

## For the owner

1. Proof hygiene (F1/F2/F8): relabel o2 as characterization, replace o3's absolute bound with a same-run direct-vs-HC comparison, and add a public-API retry test — timing bounds that pass pre-fix on a quieter box silently void future regressions.
2. Wire `drain_warnings` into a production drain point or restore compile-time warnings (F4); recheck shutdown between wait and watch registration (F3).
3. Decide the highlight range-alignment contract (F5) and the `on_file_done`-after-cancel edge (F6: align disk/slice or amend the trait doc); refresh the committed W29 search probe (F7).

Probes: `research/probes/w33-review-syntax-ws-search/probe/` (build `cargo build --release`, modes per `main.rs` usage; zero code comments), merge diffs in `diff-*.patch`, all logs in `logs/`.