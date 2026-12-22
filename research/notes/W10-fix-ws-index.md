# W10-fix — close W9 review findings for scode-workspace + scode-index
| Status | Done — 9 CLOSED / 1 PARTIAL / 2 DEFERRED of 0C/2H/3M/7L | Owner | W10 agent | Last updated | 2026-12-14 | Depends on | `W9-review-ws-index.md`, PRD 090, ADR-0008/0010, `SaveWatch.tla` |
Method: tests-first — all new `w9*` tests run on pre-fix code first (16 FAILED, assertions quoted below), then fixes. `#![forbid(unsafe_code)]`+`#![deny(missing_docs)]` kept, no new panics, deps unchanged (`cargo tree -p scode-workspace -p scode-index --depth 1`: workspace: chardetng, encoding_rs, notify(-debouncer-full), parking_lot, scode-proto, serde(_json); index: fff-search, ignore, memchr, notify(-debouncer-full), parking_lot, scode-proto).
## Findings
| # | Severity | Verdict | Fix (file:line) | Regression test (name + failing assertion on pre-fix code) |
|---|---|---|---|---|
| HIGH-1 | HIGH | CLOSED | `encoding.rs:312` utf16_stats, `:431` stats_consistent, `:474` byte_stats_utf16 (+SJIS guard `:443`); scored fallback and chardetng UTF-16 name arms gated by consistency | `utf16_no_bom_pure_scripts_w9h1` — `text="滧咓穔嵱龙楻瞊乃" little=true left: Guessed right: Utf16Le`; `latin1_bytes_not_detected_as_utf16_w9h1` — `left: Utf16Be right: Latin1` |
| HIGH-2 | HIGH | CLOSED | `scode-index/watch.rs` tombstone Coalescer (assimilate `:99`, coalesce `:142`), ported from workspace | `create_delete_burst_is_linear_w9h2` — `coalesce burst took 26.62991805s (>250ms, quadratic)` (debug, 10k pairs) |
| MEDIUM-1 | MEDIUM | CLOSED | `scode-workspace/watch.rs:267` assimilate_dest, `:368` coalesce_with_limit (Created-at-source, rename-back→Modified, dest assimilation + destroyed set) | `renamed_then_created_at_source_is_kept_w9m1` — `left:[Renamed(a->b)] right:[Renamed(a->b),Created(a)]`; `rename_back_to_source_is_modified_not_self_rename_w9m1` — `left:[Renamed(a->a)] right:[Modified(a)]`; `rename_overwrite_pending_destination_keeps_source_removed_w9m1` — `left:[Renamed(a->b)] right:[Removed(x),Renamed(a->b)]` |
| MEDIUM-2 | MEDIUM | CLOSED | `save.rs:219` keep_mine consents when `conflict \|\| deleted` | `clean_deleted_then_type_keep_mine_allows_save_w9m2` — `keep_mine after clean delete must consent` |
| MEDIUM-3 | MEDIUM | CLOSED | `trust.rs:218` is_trusted re-canonicalises keys at query time (`:231`); trust/revoke/remove_decision purge re-canonicalised-equal keys | `grant_through_future_symlink_applies_after_creation_w9m3` — `grant via future symlink lost`; `revoke_through_future_symlink_sticks_after_creation_w9m3` — `revoke via future symlink lost (fail-open)` |
| LOW-1 | LOW | DEFERRED | — | Crash window is before `mark_saved` runs, so recording a hash there cannot observe post-save bytes; needs a pre-write intent record (protocol/API change). Residual: user-confirmed restore only; `saved_secs` already suppresses when present. |
| LOW-2 | LOW | CLOSED | `ops.rs:121` rollback: file branch removes directly (NotFound=Ok, no metadata TOCTOU); refused non-empty-dir rollback leaves `rolled_back=false` | `rollback_nonempty_folder_retry_after_emptying_succeeds_w9l2` — `refused rollback marked rolled_back`; `rollback_file_already_gone_is_ok_w9l2` — unwrap `Err NotFound remove .../new.txt` |
| LOW-3 | LOW | DEFERRED | — | Rank-normalizing fff (32–122) vs supplement (~9) scores is an owner ranking decision (as W9 flagged); over-fetch alone does not fix scale starvation. |
| LOW-4 | LOW | CLOSED | `fff_engine.rs:516` engine_id(); `lib.rs:358` open_best_with_cap derives reported id from it | `open_best_over_cap_reports_ignore_engine_w9l4` — pre-fix compile failure (no such helper; old open_best_inner returned `EngineId::Fff` unconditionally) |
| LOW-5 | LOW | CLOSED | `fs.rs:850` metadata: NotFound falls back to symlink_metadata for dangling links | `metadata_dangling_symlink_reports_is_symlink_w9l5` — unwrap `Err NotFound metadata .../dangling.txt` |
| LOW-6 | LOW | CLOSED | `trust.rs:154` load canonicalises each stored key | `load_recanonicalises_stored_keys_w9l6` — `loaded symlink key not canonicalised` |
| LOW-7 | LOW | PARTIAL | IgnoreIndex O(1) flush counters `ignore_engine.rs:155`, stats `:430`; fff supplement counters `fff_engine.rs:42,859`. fff picker dirs/bytes still fold (fff 0.12 ScanProgress exposes no O(1) dirs/bytes counter) | No red assertion (perf finding): `stats_bytes_saturate_instead_of_overflow` adapted to flush path PASS; all stats outputs unchanged across suite |
## Optimizations (Divan medians, this box; >20% flagged)
| Bench | Before (W10 baseline run) | After | Note |
|---|---|---|---|
| detect_encoding_1mb_utf8 | 21.07 µs | 25.81 µs (**+22% flagged**, fastest 20.9µs both runs) | ≤2 ms budget; absolute +4.7 µs |
| detect_encoding_1mb_utf16le | 1.601 µs | 1.597 µs | sniff path unchanged |
| decode_1mb_utf8 | 2.269 ms | 2.192 ms | |
| watcher_coalesce_create_delete_all (5k pairs) | 1.709 ms | 1.562 ms | ≤16 ms PASS |
| index_100k_warm open+wait | 267.9 ms | 256.9 ms | M4 merged pre-count+supplement walk (`fff_engine.rs:207`): one walk instead of two; first after-run 486 ms under load avg >10 (fastest 195 ms), rerun quiet |
| quick_open fff p50/p95 (100k) | 6.95/23.14 ms | 3.77/6.26 ms | ≤50 ms PASS (box variance large) |
| quick_open ignore p50/p95 | 4.03/6.40 ms | 3.41/4.41 ms | <150 ms PASS |
| rss_200k bench-delta | 25.1 MiB | 20.9 MiB | ≤80 MB PASS (ignored rss test also PASS) |
## Fuzz re-runs (180 s each, release scratch under `$HOME/cache/w10-ws-index`, deleted after)
| Phase | Result (after) | Before (same harness, 15–20 s) |
|---|---|---|
| Encoding (514,053/cat; latin1 514,034 after BOM-prefix skip) | pureCJK 1, pureEmoji 0, mixed(≥20ch) 2, shortCJK 8–16ch 296 (0.06%), long4095 0, latin1-as-UTF16 155 (0.03%, dense-random gen), utf8 0, SJIS 2 (1 Guessed-mismatch, 1 UTF16-false) | pureCJK 13.9%, emoji 3.6%, mixed 0.45%, short(1–16ch) 42.5%, latin1 0.54% |
| Workspace coalesce vs FS simulation | empty-start: **0 / 6,884,769 seqs**, self-renames 0. Full-start: 66% diverge (see For owner #5) | W9: 43.5% existence divergences, 5.3% self-rename seqs |
| Index coalesce | temporary in-crate 180 s fuzz test PASSED (asserted 0 divergences, 0 self-renames; removed after run); burst 26.6 s→<250 ms debug assert | W9 replica: 6.31 s / 10k pairs (release) |
| SaveWatch vs intended oracle | **152,422,096 seqs / 4,496,346,368 steps, 0 divergences, 0 invariant fails** | W9: first-divergence all MEDIUM-2 class |
## For the owner (proposed amendment texts; docs/specs not edited)
1. `SaveWatch.tla`: add `Deleted` action (`deleted' = TRUE`, dirty ⇒ `conflict' = TRUE`, `consented' = FALSE`) and change KeepMine guard to `conflict \/ deleted` — matches Rust (`save.rs:219`).
2. ADR-0008 carve-out: "A corrupt trust.json fails closed (`E_IO`); callers may discard and re-prompt explicitly, never silently trust."
3. ADR-0010: "Over-cap trees delegate from FffIndex to capped IgnoreIndex and `open_best` reports the delegated engine. Dotfiles are indexed via a wrapper supplement merged with fff results."
4. PRD 090 §7: replace scored-detection wording with "byte-statistics discriminator (high-byte entropy/span, control-byte fraction, surrogate pairs, strict-decode cleanliness; SJIS guard)"; §3: add adversarial coalesce budget (10k create+delete pairs, 16 ms class).
5. Coalescer contract decision: current semantics are exact under the empty-start/W9-oracle model. Under apply-to-prepopulated-state semantics, chains lose intermediate overwritten paths (66% full-start divergence in our oracle). Owner options: (a) accept + document (consumers treat Renamed as overwrite; stale intermediate entries need rescan), or (b) adopt defensive `Removed(intermediate)` on chain collapse and rename-then-delete-dest (changes exact-output tests).
6. LOW-3 rank normalization policy (interleave/normalize/reserve slots); LOW-1 pre-write intent-record protocol for backups.
## Disagreements / residuals
- LOW-1's W9 fix sketch cannot close its own window (hash recorded in `mark_saved` is never recorded when the crash precedes it; `saved_secs` already suppresses offers when present) — deferred instead of a placebo fix.
- 0% at ≤3 code units is information-theoretically impossible (1 Han char ≡ swapped Hangul ≡ 2 Latin-1 chars); encoding residuals concentrate at 8–16ch (0.06%) and dense-random Latin-1 (0.03%), vs W9 rates of 1.1–75.6%.
- Full-start coalesce divergence is not fixable by slot tombstoning alone (counterexamples in fuzz output): intermediate destinations' pre-existence is not encoded in the event stream. See owner #5.
## Verify
`cargo fmt --check`, `cargo clippy --all-targets -D warnings` (default + index `--no-default-features`), `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`: clean. Tests: scode-workspace 91 passed (+13 new), scode-index 24 lib + 1 grep-rule + 1 hooks + 14 integration (+rss `--ignored` PASS), `cargo test --workspace --no-fail-fast`: all suites ok.