# W12-fix — close W11 review findings for scode-workspace + scode-index
| Status | Done — 10 CLOSED / 1 PARTIAL / 3 DEFERRED of 0C/0H/4M/10L | Owner | W12 agent | Last updated | 2026-12-14 | Depends on | `W11-review-ws-index.md`, `W10-fix-ws-index.md`, PRD 090, ADR-0008/0010, `specs/tla/SaveWatch.tla` |
Method: tests-first — all new `w12*` tests run on pre-fix code first (failures quoted below), then fixes. `#![forbid(unsafe_code)]`+`#![deny(missing_docs)]` kept, no new panics, deps unchanged (`cargo tree --depth 1`: workspace: chardetng, encoding_rs, notify(-debouncer-full), parking_lot, scode-proto, serde(_json); index: fff-search, ignore, memchr, notify(-debouncer-full), parking_lot, scode-proto). One spec file edited per brief exception (`SaveWatch.tla`, LOW-6); TLC exit 0 on it.
## Findings
| # | Severity | Verdict | Fix (file:line) | Regression test (name + failing assertion on pre-fix code) |
|---|---|---|---|---|
| MEDIUM-1 | MEDIUM | CLOSED | `trust.rs:128` StoredDecision{trusted,seq} (+persisted `seq`, `:211` save, `:220` fresh_seq); `is_trusted` tie-break `:301` seq-desc then fail-closed | `conflicting_future_symlink_decisions_resolve_by_recency_w12m1` — `grant-then-revoke via future symlink resolved trusted (fail-open)` |
| MEDIUM-2 | MEDIUM | CLOSED | `encoding.rs:490` sjis_blocks_utf16 (full untruncated sample, dominance `single < two*2` at `:478`) applied on all 3 claim paths (`:623` byte_stats, `:672` scored, `:775/:786` chardetng arms) | `sjis_ascii_mixed_not_stolen_by_utf16_w12m2` — `left != right failed: Decoded{... encoding: Utf16Le, lossy: true}` |
| MEDIUM-3 | MEDIUM | CLOSED | `encoding.rs:522` single_byte_score (Latin-1 only), `:541` utf16_beats_single (units>=128 or hi_frac>=0.35 exempt), gated span+margin path `:583` + chardetng arms | `latin1_prose_not_stolen_by_utf16_w12m3` — `left: Utf16Be right: Latin1` (mojibake text) |
| MEDIUM-4 | MEDIUM | CLOSED | Both coalescers: record every rename dest in `destroyed` (`scode-workspace/watch.rs:603`, `scode-index/watch.rs:356`), defensive Removed on vacate (chain/rename-back/delete/Created-tombstone), dest-alias fresh-push (`:617`/`:362`), symbolic repair pass (`:360`/`:105`) | `preexisting_intermediate_destroyed_by_chain_and_delete_w12m4` (both crates) — `left: [Renamed(a->c)] right: [Renamed(a->c), Removed(b)]` |
| LOW-1 | LOW | DEFERRED | — | Needs pre-write intent record (protocol/API change); crash window precedes `mark_saved`; restore stays user-confirmed, `saved_secs` suppression remains. |
| LOW-2 | LOW | DEFERRED | — | Rank normalisation/reserve-slots is an owner policy call (fff 32–122 vs supplement ~9 scores); unchanged from W11. |
| LOW-3 | LOW | CLOSED | `fff_engine.rs:261` PickerStatsCache keyed by O(1) scan-progress fingerprint (`:894` stats fold cached) | `fff_search_excludes_skipped_dir_hits_w12l8` stats-equality tail (perf finding: no deterministic red; values identical across repeated calls, freshness by fingerprint) |
| LOW-4 | LOW | CLOSED | `fff_engine.rs:147` pre-count counts non-dirs under skipped names before continuing (matches old PreCountVisitor) | `fff_pre_count_counts_skipped_name_files_w12l4` — `left: Fff right: Ignore` (stats files=0 capped=false pre-fix) |
| LOW-5 | LOW | CLOSED | `fs.rs:862` metadata falls back to symlink_metadata on ELOOP (raw OS error 40, Unix) as well as NotFound | `metadata_symlink_loop_reports_is_symlink_w12l5` — unwrap `Err Io "Too many levels of symbolic links (os error 40)"` |
| LOW-6 | LOW | CLOSED | `save.rs:443` Model gains `deleted` + Deleted action (`:493`); `specs/tla/SaveWatch.tla` gains `deleted` var/action, KeepMine/Reload guards `conflict \/ deleted`, Save guard | Extended `conflict_props` proptest (coverage completion — Rust already matched the intended oracle; spec+TLC are the change, TLC exit 0, 1202 states) |
| LOW-7 | LOW | CLOSED | `settings.rs:28` strip_jsonc iterates strip_jsonc_once (`:47`) to a fixpoint | `strip_jsonc_is_idempotent_w12l7` — `left: ",}" right: "}"` for input `,,}` |
| LOW-8 | LOW | PARTIAL | `fff_engine.rs:760` search post-filters skipped-dir hits with paging over-fetch (`:768`) so limit cannot be consumed by target/ hits | `fff_search_excludes_skipped_dir_hits_w12l8` — `skipped-dir hit returned: [.../target/zzneedle.rs ...]`; residual: stats() still counts skipped-dir files (fff 0.12 FileItem.path is pub(crate)) |
| LOW-9 | LOW | CLOSED | `ops.rs:89` created_identity + `:112` replaced_error (dev+inode+len via std symlink_metadata, never trait fs); OptimisticOp gains `identity`/`len` (`:78`) | `rollback_file_replaced_after_create_keeps_replacement_w12l9` + `..._dir_...` — `called Result::unwrap_err() on an Ok value: ()` (both) |
| LOW-10 | LOW | DEFERRED | — | Short (8–16ch) no-BOM UTF-16 residual largely information-theoretic (all-ASCII-byte kana/Han texts); final fuzz numbers below. MEDIUM-3 gate trades a small short-Han increase (see fuzz). |
Also closed: `scode-index/lib.rs` open_best doc now states over-cap delegation (W11 LOW-4-verified residual wording).
## Optimizations (Divan medians, this box; >20% flagged)
| Bench | Before | After | Note |
|---|---|---|---|
| detect_encoding_1mb_utf8 | 26.07 µs | 40.03 µs | **+54% flagged**, +14 µs abs; ≤2 ms PASS (box variance; sniff/utf8 path untouched by diff) |
| detect_encoding_1mb_utf16le | 1.631 µs | 1.687 µs | ≤2 ms PASS |
| decode_1mb_utf8 | 2.612 ms | 2.433 ms | |
| save_1mb_ack | 4.465 ms | 4.708 ms | +5% |
| settings_load_jsonc | 3.024 µs | 2.979 µs | fixpoint iteration cost nil at settings sizes |
| watcher_coalesce_batch | 106.8 µs | 106.9 µs | symbolic repair gated to rename-bearing batches (borrowed-key maps) |
| watcher_coalesce_create_delete_all | 1.546 ms | 2.26 ms | **+46% flagged** (run variance 1.5–2.8 ms observed); ≤16 ms PASS |
| index_100k_warm open+wait | 268.6 ms | 235 ms | ≤2 s PASS |
| quick_open fff p50/p95 (100k) | 5.492/10.674 ms | 4.124/6.372 ms | ≤50 ms PASS |
| quick_open ignore p50/p95 (100k) | 3.338/4.678 ms | 3.288/4.339 ms | <150 ms PASS |
| rss_200k bench-delta | 26.1 MiB | 23.9 MiB | ≤80 MB PASS (ignored rss test also PASS) |
| watch_subscribe_ignore_100k | 97.6 ms | 71.21 ms | |
LOW-3 stats cache: no dedicated Divan bench drives stats() per-iteration; repeated stats() on the 200k fixture now hits the O(1) fingerprint path after first fold (values verified identical by test).
## Fuzz re-runs (180 s per phase, release scratch under $HOME/cache/w12-ws-index/fuzz-scratch, deleted after; seed 42)
| Phase | After (180 s, seed 42) | Before (W11 / same-harness HEAD A/B) |
|---|---|---|
| SJIS prose mixed10 (~5% ASCII/char) | **0 / 3,558,896** false UTF-16 | W11 ~19–20%; HEAD same-harness 12.8% |
| SJIS prose mixed40 (40% ASCII/char — harsher than W11 segment gen) | 432 / 3,558,896 (0.012%) | W11 52–62%; HEAD same-harness 31.9% |
| Latin-1 prose UTF-16 claims | short 3 / mid 96 / long 0 per 1,711,219 | HEAD: short 15.6%, mid 2.6%, long 0 (W11: 23.3% / 3.4% / 0%) |
| Genuine no-BOM UTF-16 (detect+text+roundtrip) | han 0.037%/2.11% (long/short), hangul 0.011%/0.88%, emoji 0.34%/0.67%, kana 9.35%/30.1% | HEAD same-harness: han 0.025%/1.50%, hangul 0.010%/0.87%, emoji 0.34%/0.64%, kana 9.34%/30.2% (kana pool is dakuten-heavy: all-ASCII-byte texts are ambiguous — LOW-10) |
| Trust recency oracle (future-link grant/revoke sequences) | **0 mismatches / 915,072 queries, fail-open 0** (457,536 scenarios) | W11: 18/1,050 mismatch, 10 fail-open |
| Coalesce vs FS simulation, ws (empty/full/random starts) | **0 divergences / 32,901,731 seqs, self-renames 0** | W11 full-start 64.3% diverge |
| Coalesce vs FS simulation, ix | **0 divergences / 31,811,623 seqs, self-renames 0** | W11 full-start 64.2% diverge |
| JSONC mutations | **0 non-idempotent / 199,110,513**, panics 0 | W11: 83,276 / 11,933,696 strip-idempotence fails |
## For the owner (proposed amendment texts; docs not edited)
1. ADR-0008 carve-out: "A corrupt trust.json fails closed (`E_IO`); callers may discard and re-prompt explicitly, never silently trust." Trust decisions now carry a persisted sequence number for recency tie-breaks.
2. ADR-0010: "Over-cap trees delegate from FffIndex to capped IgnoreIndex and `open_best` reports the delegated engine. Dotfiles are indexed via a wrapper supplement. Search results under skipped dirs (`target/`, `.git/`, …) are post-filtered at the wrapper (stats counts still include them: fff 0.12 exposes no public file paths)."
3. PRD 090 §7: replace scored-detection wording with "byte-statistics discriminator (high-byte entropy/span, control-byte fraction, surrogate pairs, strict-decode cleanliness; SJIS guard on the full untruncated sample applied to every UTF-16 claim path; span+margin claims must beat the Latin-1 score unless units>=128 or hi_frac>=0.35)"; §3: add adversarial coalesce budget (10k create+delete pairs, 16 ms class).
4. LOW-1 pre-write intent-record protocol for backups; LOW-2 supplement rank-normalisation policy (interleave/normalize/reserve slots).
## Disagreements / residuals
- MEDIUM-4 went beyond the review sketch: defensive Removed alone still diverged under a denser generator (rename dest aliasing another slot's source inverts slot order). The symbolic repair pass (both-decisive mismatches only) makes existence exact for every initial set by construction; exact-output tests updated accordingly (chain, rename-back, delete-dest now include defensive Removed).
- LOW-4's probe is a *file named* `target`, not files under `target/` (the walker prunes skipped dirs, as the old PreCountVisitor did): pre-count now matches old counting exactly; it does not descend into skipped dirs.
- LOW-9 residual: a same-name remove+recreate can reuse the freed inode (observed on ext4); identity+len catches simultaneous-existence replacement and any content rewrite, not that instant-reuse corner (documented in `replaced_error`).
- LOW-10: my generator's kana pool (dakuten-heavy) fails ~9%/30% long/short on HEAD too (all-ASCII-byte texts are information-theoretically ambiguous); rates unchanged by this diff except the noted span-gate Han tradeoff.
## Verify
`cargo fmt --check`, `cargo clippy --all-targets -D warnings` (default + index `--no-default-features`), `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`: clean. Tests: scode-workspace 99 passed, scode-index 25 lib + 1 grep-rule + 1 hooks + 16 integration (rss `--ignored` PASS), `cargo test --workspace --no-fail-fast`: **525 passed / 0 failed**, TLC SaveWatch exit 0.