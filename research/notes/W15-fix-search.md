# W15-fix — close the W15 review findings for search

| Status | Done — 5 CLOSED (M1, L1-L3, scode-index LOW-F1), 0 partial, 0 deferred in scope |
| Owner | W15-fix agent |
| Last updated | 2026-12-15 |
| Depends on | `research/notes/W15-review-search.md`, `research/notes/W15-review-ws-index.md` (LOW-F1), `research/notes/W14-fix-search.md`, brief `research/briefs/W15-fix-search.md` |

Method: read both reviews in full; regression tests written first and proven red on pre-fix `src` (stash proof below), then fixes; release re-fuzz of the reviewer's failing categories (cancel/caps/symlink, 181 s each, scratch harness deleted); Divan before/after via adjacent `git stash` runs at load 5.0-7.0 on 6 cores. Brief's `scode-wt-w8-fix-search` worktree was absent; executed in `scode-wt-w15-fix-search` @ `opt/w15-fix-search`, env `CARGO_TARGET_DIR=$HOME/cache/w15-search-target`, `TMPDIR=$HOME/cache/tmp`; scratch `$HOME/cache/w15-search` deleted after.

## Findings

| # | Sev | Disposition | Fix (file:line) | Regression test + failing assertion on pre-fix code (`git stash push -- crates/scode-search/src/text.rs`, all 10 FAILED) |
|---|---|---|---|---|
| M1 | MEDIUM | CLOSED | `crates/scode-search/src/text.rs:1584` `search_slice` collect-before-emit (`:1621`), delivery mirrors `EmitState` (`:1658`): per-match `is_current`, count before `on_match`, `acknowledge()` if cancelled, no `on_file_done` after cancel/false | `m1_slice_cancel_on_first_match_returning_true_stops_delivery`: `left: 30 right: 1` (disk delivered=1); `m1_slice_cancel_and_false_on_fifth_match_counts_that_match`: `left: 4 right: 5`; `m1_slice_false_without_cancel_counts_match_and_suppresses_done`: `left: 2 right: 3`; `m1_slice_cancel_in_on_file_suppresses_done_and_acknowledges` (k=0): `left: [0] right: []` |
| L1 | LOW | CLOSED | Same loop (`text.rs:1658`): cap check before delivery (collector cap+1 probe never delivered), `truncated := sink.truncated() \|\| truncated_by_cap`; exactly-at-cap never trips the check | `l1_slice_cap_one_delivers_one_match_and_truncates`: `left: 2 right: 1`; `l1_slice_cap_100_delivers_100_matches_and_truncates`: `left: 101 right: 100`; `l1_slice_exactly_at_cap_is_not_truncated` (8000/8000): panicked `exactly-at-cap (8000 of 8000) must not be truncated` |
| L2 | LOW | CLOSED | `text.rs:873` `root_listing_ancestor` (cached, shallowest), `:924` `index_path_allowed` per-path fallback (`:935` resolved root for hidden + dirlink checks); `:1022` `listing_root_spelling` unbounded scan (was `take(64)`), caches wired in `index_paths` | `l2_index_spelling_finds_root_after_70_outside_entries`: `left: 4 right: 2` (walker=2); `l2_index_mixed_spelling_entries_apply_hidden_and_dirlink_policy`: `left: 4 right: 2` |
| L3 | LOW | CLOSED | `text.rs:837` `canonical_parent`, `:854` `is_explicit_canonical_root` (canonical equality + same canonical spelled parent), used at `:950` (hidden) and `:969` (symlink), and `:1035` so an impostor cannot become the effective root | `l3_index_same_name_same_target_symlink_in_other_dir_is_not_root`: `left: 2 right: 1` (walker=1, both `t1/link.txt` and `t2/link.txt` delivered pre-fix) |
| LOW-F1 | LOW | CLOSED (test-only) | `crates/scode-index/tests/index_integration.rs:310` `fff_stats_bytes_refresh_after_ttl_w14l1`: bounded polling probe (25 ms, 10 s deadline) replaces fixed 700 ms sleep; exact 1 -> 5001 asserts kept | No deterministic red (passed isolated pre-fix, as the review recorded: failed threads=32 run 5/5 + workspace under load); the review's polling probe refreshed at ~251 ms, product TTL logic unchanged |

M5 (100k worst-index p50) and L7 (language coverage) remain carried PARTIAL exactly as in the W15 review; outside this brief's scope, untouched.

## Optimization — Divan batch-p50 medians (ms), before (stashed pre-fix src) -> after, adjacent runs; load 5.0-7.0/6 cores

| Bench | Before | After | Δ |
|---|---:|---:|---:|
| `search_text_100k_worst_index_first_results` | 407.054 | 425.740 | +4.6% |
| `search_text_100k_worst_first_results` (walker, unchanged code) | 218.514 | 285.206 | +30.5% |
| `search_text_100k_first_results` | 0.750 | 0.604 | -19.5% |
| `search_text_100k_full` | 984.471 | 1049.935 | +6.6% |
| `search_text_100k_full_regex` | 923.011 | 979.251 | +6.1% |
| `search_structural_10k_full` | 174.799 | 175.192 | +0.2% |
| `search_structural_10k_first_results` | 0.784 | 0.768 | -2.0% |
| `palette_10k_entries` (control) | 0.245 | 0.199 | -18.8% |
| `cancel_latency_100mb_single_line` | 1.190 | 1.148 | -3.5% |

Verdict: worst-index +4.6% is within load noise (unchanged walker control swung +30.5% between the same adjacent runs); textual-strip listings pay no new syscalls, canonicalize only on strip-failure behind the ancestor cache.

## Fuzz re-run (release scratch harness, deleted after; slice-vs-disk exact compare on delivered/done/on_file/files/matches/truncated/cancelled/binary/ack)

| Phase (181 s each, 543 s total) | Cases | Failures |
|---|---:|---:|
| Cancel: modes always / cancel+true / cancel+false / false-only / cancel-in-on_file (k=0) / on_file-false / cancel-in-on_done / pre-cancelled; caps 0,1,2,3,5,7,30,100,10000; workers 1/2/4; binary/empty/no-match | 229,676 | 0 |
| Caps: caps 0,1,2,100,7999,8000,8001,10000,`usize::MAX`,N-1,N,N+1; dense 8000-line files; slice delivered<=cap invariant per case | 82,176 | 0 |
| Symlink: tree matrix (root spellings normalized/`spacer/../`/`./`, follow x, workers 1/2/4, padding 0/63/64/65/70/80 outside-first, shuffled/mixed listings), L3 permutations (incl. hidden), explicit file roots, +24 deterministic structural combos over shared `index_paths` | 82,852 | 0 |

## Verify (all pass)

`cargo fmt -p scode-search -p scode-index` + `--check` OK; `cargo test -p scode-search` 96 passed (86 baseline + 10 new in `tests/w15_regressions.rs`), `-p scode-index` 46 passed + `--ignored` rss 1 passed (search has 0 ignored); `cargo clippy -p scode-search -p scode-index --all-targets -- -D warnings` clean; `RUSTDOCFLAGS="-D warnings" cargo doc -p scode-search -p scode-index --no-deps` clean; `cargo bench -p scode-search` before/after above; `cargo test --workspace --no-fail-fast` 597 passed / 0 failed / 4 ignored (40 suites). Dependency direction unchanged: `cargo tree -p scode-search -e normal --depth 1` = ast-grep-core, ast-grep-language, grep-regex, grep-searcher, ignore, memchr, regex, scode-doc, scode-index, scode-proto, scode-syntax, serde, serde-saphyr (no nsh/tokio/lsp-types/nucleo); `#![forbid(unsafe_code)]` + `#![deny(missing_docs)]` intact in both crates; no public API signature change, no new panics.

## For the owner

1. PRD 090 §5: add "Slice search applies the same cap/cancel emission rules as disk search: per-match cancel check, count before `on_match`, acknowledge on cancel, no `on_file_done` after cancel/false, at most `max_results` delivered, exactly-at-cap not truncated."
2. `specs/tla/SearchCancel.tla` traceability: add "`search_slice` collects first, then emits like `EmitState` (`on_file` at emission, per-match `DropStale`, count-before-`on_match`, `Ack` on cancel); its collector cap+1 probe item is never delivered."
3. `specs/tla/README.md:21`: replace "all four configs green … in all four specs" with "all five configs green … in all five specs" (carried from W14, still accurate).
4. Pool latent (proposed, not implemented, unchanged from W14): wrap worker `work()` in `catch_unwind`; on panic `record_error` + empty `FileResult` so the dispatcher total is met.

## Disagreements / notes

- L1 `truncated`: implemented as a cap-trip flag mirroring `EmitState`, not the review's literal `collected_len > max_results` formula. They agree when delivery completes; when a sink stops delivery early (false/cancel) before the cap, the flag matches disk (`truncated=false`) where the literal formula would diverge.
- M1 goes one step past the loop sketch: `search_slice` now collects before calling `on_file` (matcher build and oversize handling moved accordingly), mirroring disk worker+emitter timing. This is what makes k=0 (cancel inside `on_file`) match disk for non-empty, empty, binary and oversized slices alike, instead of aborting collection with an empty `on_file_done`.
- L2(b) fixture adds a mixed-spelling `.hdir` entry to the reviewer's dirlink-only probe, hence pre-fix `4 vs 2` here vs `3 vs 2` there.
- Truly-outside listings (no ancestor canonicalizing to the root) keep the pre-existing permissive fallback; scoping an index to its root remains the caller's/index's choice (W14 note). The fix closes under-root paths whose spelling merely missed the textual strip.
- Brief worktree/branch (`scode-wt-w8-fix-search`, off 7be8f52) was absent/different here; worked on the session branch above, whose HEAD contains all three W15 reviews.