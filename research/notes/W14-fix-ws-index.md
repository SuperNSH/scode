# W14-fix - close the W13 review findings for ws-index
| Status | Done - 5 CLOSED / 0 PARTIAL / 8 DEFERRED (of 2 MEDIUM + 11 LOW) | Owner | W14 agent | Last updated | 2026-12-15 | Depends on | `W13-review-ws-index.md`, PRD 090, ADR-0008/0010 |
Method: tests written first and run on pre-fix code (failing assertions below), then fixes; Divan before/after on the same box (after-runs at loadavg 13-20, before-runs unrecorded load - treat small deltas as noise); scratch fuzz crate under `$HOME/cache/w14-ws-index` (deleted after); `cargo test --workspace --no-fail-fast` 561 passed / 0 failed; clippy `-D warnings` clean (default + index `--no-default-features`), rustdoc `-D warnings` clean, fmt `--check` clean. Brief named worktree `scode-wt-w8-fix-ws-index` (absent); executed in `scode-wt-w14-fix-ws-index` on `opt/w14-fix-ws-index` at the same base.

| # | Sev | Verdict | Fix (file:line) | Regression test + pre-fix failing assertion |
|---|---|---|---|---|
| MEDIUM-1 | MED | CLOSED | ws `watch.rs:34,933` scan+register in `convert`; ix `ignore_engine.rs:108,541` scan+register+Rescan-on-overflow | `created_dir_immediate_files_are_synthesized_w14m1` (ws) - pre-fix: `timed out waiting for created e.txt in new dir; seen=[Created(fresh), Created(fresh/sub)]`; `ignore_watch_new_dir_immediate_file_w14m1` (ix) - pre-fix: `timed out waiting for Created fresh/e.txt; saw [Created(fresh)]` |
| MEDIUM-2 | MED | CLOSED | `fff_engine.rs:781` constant `page_size=1024`, `want=1024` (inner limit break unchanged) | `fff_paging_over_many_skipped_hits_is_fast_w14m2` - pre-fix (debug): `paging over skipped hits took 8.424079016s (page tied to caller limit)` |
| LOW-1 | LOW | CLOSED | `fff_engine.rs:270,275,929,947` 250ms TTL on stats cache + lag documented in `lib.rs` trait doc | `fff_stats_bytes_refresh_after_ttl_w14l1` - pre-fix: `assertion left==right failed: stale bytes after resize+TTL: bytes: 1 vs 5001` |
| LOW-2 | LOW | DEFERRED | none - see Disagreements (noise + uncharacterized repair-gating conditions) | - (chain/pairs timed in scratch, below) |
| LOW-3 | LOW | CLOSED | `settings.rs:130` whole comma/whitespace run decided in one lookahead (linear) | `strip_jsonc_comma_bomb_is_linear_w14l3` - pre-fix (debug): `strip_jsonc comma bomb took 29.124837799s (quadratic fixpoint)` |
| LOW-4 | LOW | DEFERRED | none shipped - A/B below shows the only effective gate breaks kana/CJKext; needs owner policy | `latin1_dense_short_not_stolen_by_utf16_w14l4` written+run pre-fix (`left: Utf16Le` claim on 18B dense Latin-1), then reverted with the fix (see Disagreements) |
| LOW-5 | LOW | DEFERRED | unchanged - short no-BOM UTF-16 residual is largely information-theoretic (reviewer: below ~17 chars) | - (enc-timed fuzz below) |
| LOW-6 | LOW | CLOSED | `trust.rs:177,191` legacy seq kept 0 (no file-order synthesis); load-collapse prefers untrusted on equal-seq tie; query tie already fail-closed | `legacy_trust_collisions_fail_closed_w14l6` - pre-fix: `legacy collision (revoke-first) resolved trusted (fail-open)` |
| LOW-7 | LOW | DEFERRED | none - display-only Guessed mojibake; Latin-1 preference for short guesses is an owner policy call | - |
| LOW-8 | LOW | DEFERRED | none - fff 0.12 `FileItem.path` is `pub(crate)`; only public accessor `dir_str()` allocates per file, prohibiting per-fold subtraction at 200k scale; needs upstream API | - |
| LOW-9 | LOW | DEFERRED | none - check-then-remove TOCTOU cannot be closed with std path APIs (needs dirfd/unlinkat or rename-to-unique+reverify protocol) | - |
| LOW-10 | LOW | DEFERRED | none - dotfile supplement starvation needs owner rank-normalisation/reserve-slots policy | - |
| LOW-11 | LOW | DEFERRED | none - needs pre-write intent record (backup protocol change, owner) | - |

## Optimization before/after (Divan medians; after-runs loadavg 13-20)
| Bench | Before | After | Note |
|---|---|---|---|
| ws `watcher_coalesce_batch` / `_create_delete_all` | 128.1us / 2.163ms | 110.1us / 1.871ms | within noise, pass |
| ws `detect_encoding_1mb_utf8` / `_utf16le` | 23.35us / 1.721us | 39.77us / 1.681us | utf8 delta = load noise (encoding.rs unchanged in final diff) |
| ws `settings_load_jsonc` | 3.494us | 4.986us | noise; comma bomb itself: 899ms (W13 release) -> 194us (scratch release, post-fix) |
| ix `quick_open_100k_warm` p50/p95 (fff) | 16.726/31.912ms | 8.915/19.868ms | fav, noise-dominated |
| ix `quick_open_ignore_100k` p50/p95 | 4.014/8.798ms | 4.004/5.700ms | pass |
| ix `index_100k_warm` / `rss_200k` delta / `watch_subscribe_ignore_100k` | 522.2ms / 34.0MiB / 91.93ms | 279.7ms / 20.3MiB / 81.5ms | all within box variance |
| MEDIUM-2 targeted (2000 skipped hits, limit10) | debug search 8.424s FAIL; release probe search alone 259-483ms | release whole test (open+wait+search) 0.36s pass; debug pass <1s assert | constant 1024 page: ~2 fff calls vs ~200 |

## Fuzz re-run (scratch, release, deleted after)
| Phase | Result |
|---|---|
| Encoding timed 185s (Latin-1 dense/realistic + UTF-16 han/kana/hangul/emoji bands) | latin1_cases=5,400,000 utf16_claims=71,052 (1.32% mixed adversarial bands; realistic-density band 0/60,000 in baseline) - LOW-4/LOW-7 residuals stand by deferral; utf16_cases=6,480,000 misdetect=287,173 (4.43%, dominated by 4-7ch - LOW-5 stands) |
| Encoding A/B for LOW-4 (60k Latin-1 dense16-25 + 20k/script UTF-16) | blanket units<32 gate: dense claims 3,085->325, but kana 8-16 misdetect 255->2,168/20k and kana 17-40 5->480/20k, cjkext 8-16 556->1,912 - rejected; `beats_single` scoping alone: byte-identical counts (zero effect) |
| Coalescer existence fuzz 180s (random initial sets, valid ops, apply-output oracle) | 45,475,194 sequences, 0 divergences (ws twin via public `coalesce`) |
| JSONC mutations + bomb | 200,000 mutations, 0 non-idempotent; 20k comma bomb 194us post-fix (was 29.1s debug pre-fix in committed test) |
| Watcher new-dir (MEDIUM-1) | committed integration tests above pass deterministically post-fix (scan at convert/bridge time) |

## For the owner (proposed amendments - docs/specs NOT edited)
- ADR-0008 (trust): add "Legacy decisions without a sequence number keep seq 0; equal-seq collisions (load-time or query-time, e.g. via a later-created symlink) resolve fail-closed (untrusted). New decisions always carry seq >= 1."
- ADR-0010 (fff wrapper): add "stats() dirs/bytes are a fingerprint+TTL (250ms) cached fold and may lag an in-place size-only edit by up to the TTL; stats() still counts files under skipped dirs (fff 0.12 exposes no allocation-free FileItem path accessor - pending upstream API)."
- PRD 090 section 3 (watcher): add "On Created(dir) the bridges register a non-recursive watch and scan the directory (bounded, 1000 entries per created dir); entries not in the OS batch are synthesized as Created; overflow emits Rescan/RescanNeeded."
- PRD 090 section 7 (stats): add the stats lag + skipped-dir counting wording from the ADR-0010 proposal.
- Encoding policy (LOW-4/5/7): decide the small-cover trade-off with the A/B numbers above (dense Latin-1 claims vs short kana/CJKext misdetect) and whether short Guessed windows-125x should prefer lossless Latin-1.
- LOW-2/9/10/11: coalescer adversarial budget wording (090 section 3), rollback unlinkat protocol, dotfile rank-normalisation policy, backup pre-write intent record - all need owner decisions before implementation.

## Disagreements / notes
- LOW-4: the review sketch (`beats_single` also when units<32) measured zero effect on every category because dense claims arrive via the non-gated strong paths; gating those paths (the only effective variant) regresses genuine kana/CJKext by ~8x. Not small/risk-free - deferred for owner A/B policy, contrary to the sketch's framing.
- LOW-2: deferred. Scratch chain/pairs medians varied ~1.7x between runs on unchanged code (loadavg 13-20); repair-disabled probe suggested repair is ~1/3 of chain cost but the exact conditions that lose assignments (the reason W12 repair exists) are not characterized, so flag-gating risks reintroducing W11 MEDIUM-4 divergences. Pairs remain well under budget.
- MEDIUM-2 test uses limit=10, not limit=1: in every probed tree fff ranked the single src hit first, so limit=1 took 1 call (0.6-7ms) even pre-fix; the O(skipped/limit) cost appears when paging must exhaust skipped hits to fill/exhaust the limit.
- Dependency direction unchanged: `cargo tree --depth 1` ws = chardetng, encoding_rs, notify, notify-debouncer-full, parking_lot, scode-proto, serde, serde_json; ix = fff-search, ignore, memchr, notify, notify-debouncer-full, parking_lot, scode-proto (no-default: same minus fff-search). `#![forbid(unsafe_code)]` + `#![deny(missing_docs)]` kept; no new non-test unwrap/expect/panic in the diff; no public API changes (one trait-doc amendment only).