# W15-review — re-check scode-workspace + scode-index after the W14 fix wave
| Status | Done — **PASS** (0 critical / 0 high / 0 medium / 11 low) | Owner | W15 agent | Last updated | 2026-12-15 | Depends on | `W13-review-ws-index.md`, `W14-fix-ws-index.md`, PRD 090, ADR-0008/0010, `specs/tla/SaveWatch.tla` |
Method: verified every W14 CLOSED claim at HEAD `2a44501` (merge `8ebc3ec`, fix `1640eb9`); `cargo test -p` both crates green on rerun (ws 103, ix 25+1+1+19, rss `--ignored` PASS), clippy `-D warnings` clean (default + ix `--no-default-features`), suites 5x `--test-threads=32` (runs 1-4 green, run 5 = LOW-F1 only), workspace 586 passed / 1 failed (same LOW-F1), TLC 5/5 green (SaveWatch 1202 states); release differential fuzz scratch under `$HOME/cache/w11-ws-index` (264.5 s full run + 40 s seeded top-up + probes, deleted after); Divan rerun at loadavg ~4-6 (W14-after ran at 13-20). Brief named worktree `scode-wt-w11-ws-index` (absent); executed in `scode-wt-w15-ws-index` on `opt/w15-ws-index`.
## Fix verification (W13 finding -> W14 fix -> merged code)
| Finding | Verdict | Evidence (`file:line`, test meaningful?) |
|---|---|---|
| MEDIUM-1 watcher new-dir loss | VERIFIED (existence) | ws `watch.rs:34,843-885,933` + ix `ignore_engine.rs:108,405-460,541` scan+register, Rescan on truncate; tests ws `watch.rs:1276`, ix `index_integration.rs:232` wait for synthesized files (meaningful). Probes: any-kind delivery 10/10 both bridges (kind may be Modified — in-repo consumer handles both, `scode-app/poll.rs:103`); 1200-file truncated dirs emit Rescan/RescanNeeded both. Fresh cost/error-path lows F2/F3 below. |
| MEDIUM-2 fff paging O(skipped/limit) | VERIFIED | `fff_engine.rs:781` constant `page_size=1024`; test `index_integration.rs:262` (2000 skipped, limit=10, exact src hit + <1 s) meaningful. Probe: limit=1 median 4.4 ms, limit=10 12.0 ms. |
| LOW-1 stats bytes stale | VERIFIED* | `fff_engine.rs:275` 250 ms TTL, `:929` expiry filter, doc `lib.rs:322`; test `index_integration.rs:297` asserts exact 1->5001 (meaningful) but fixed 700 ms sleep flakes — LOW-F1. Polling probe: refreshed at 251 ms. |
| LOW-3 strip_jsonc quadratic | VERIFIED | `settings.rs:127-136` whole comma-run lookahead; test `settings.rs:669` exact output + <250 ms + kept-verbatim cases (meaningful). Fuzz: 600k mutations 0 diff vs transcribed pre-fix algorithm, 0 non-idempotent; 200k-comma bomb 2.4 ms. |
| LOW-6 legacy trust collisions | VERIFIED | `trust.rs:182` legacy seq kept 0, `:191` load-collapse prefers untrusted on tie; test `trust.rs:545` both file orders assert untrusted (meaningful). Fuzz: 6000 scenarios/358,461 queries 0 mismatches vs recency oracle; 8 legacy trials (both orders × link absent/present × explicit equal seq) 0 fails. |
| DEFERRED ×8 (LOW-2/4/5/7/8/9/10/11) | STANDS | Each re-judged under Findings (deferred): bursts/encoding rates measured, LOW-8/10 reproduced by probe, LOW-9/11 code unchanged (`ops.rs:110`, `backup.rs:180,258`). No deferral reason contradicted. |
## Findings
### MEDIUM
None.
### LOW (fresh, on W14-new code)
LOW-F1 (test flake) `fff_stats_bytes_refresh_after_ttl_w14l1` (`index_integration.rs:297-313`) fixed 700 ms sleep vs fff watcher latency: FAILED in threads32 run 5/5 and in the workspace run (bytes stayed 1; loadavg 13-18), PASSED isolated 3/3 and on reruns; polling probe refreshes at 251 ms, so product TTL logic is correct — the test's fixed sleep is not. Fix: poll `stats()` until bytes==5001 with a 10 s deadline (keep exact before/after asserts).
LOW-F2 (scan cost, poll thread) W14 scan caps 1000 entries *per created dir* only (`watch.rs:34`, `ignore_engine.rs:108`); a batch with many created dirs scans unboundedly in aggregate, ancestor+descendant Created pairs (common: committed test sees both) rescan nested trees, and ws `watch.rs:873` does a linear `created_dirs.contains` per event. `convert` runs on the `poll`/`recv_timeout` caller thread, so timeouts can be exceeded arbitrarily. Fix: aggregate per-batch scan budget (then Rescan), HashSet for created_dirs, skip dirs already covered by an ancestor scan in the same batch (est. nested-chain scan work /depth; unmeasured prototype).
LOW-F3 (scan TOCTOU + swallowed watch errors) Both scans check `symlink_metadata.is_dir` then `debouncer.watch`/`read_dir` without rechecking the popped dir (`watch.rs:862,933`, `ignore_engine.rs:425,541`): a dir swapped for a symlink in between is followed and outside paths synthesized (subentries use `DirEntry::file_type`, safe); all new `debouncer.watch` calls discard errors (`watch.rs:862,879`, `ignore_engine.rs:425,435`) with no Rescan flag, so a failed watch (inotify limits) silently loses later creations. Fix: recheck `!is_symlink && is_dir` before each `read_dir`; set the truncated/rescan flag when `watch` errors. Local-race only; not live-reproduced.
### LOW (W13 deferred, re-verified — deferral stands)
LOW-2 Coalescer rename-chain cost: bursts at loadavg ~5, medians of 15 — pairs 10k ws 2.36 ms / ix 3.60 ms (PASS <16 ms); chains 10k ws 15.36 ms / ix 20.36 ms; created-at-source ws 15.54 / ix 16.26 ms (at loadavg ~13 in the full run: chains 32.4/18.2 ms, pairs 2.60/7.39 ms). Headroom gone ~10k as in W13; repair-gating risk argued in W14 still applies.
LOW-4 Latin-1 UTF-16 claims: dense-short (30% accents, 8-25 B) 443/11,371 (3.9%), accent15-short 174/11,520 (1.5%), realistic-short 3/11,683 (0.03%), mid/long ≈0. W14 A/B (gate breaks kana/CJKext) not contradicted; needs owner policy.
LOW-5 Short no-BOM UTF-16: pool han 8-16ch 56/3,170 (1.8%), 17ch+ 0; uniform kana 8-16 18/602 (3.0%), 17ch+ ≈0; 4-7ch info-band 11-44% by script. Rates ~W13; largely information-theoretic below 17 chars.
LOW-7 Guessed mojibake (display-only, byte round-trip preserved, rt_fail≈0): Latin-1 exact-text failures real-short 1,488/11,683 (12.7%), real-mid 2,010/11,819 (17.0%). Owner Latin-1-preference policy still open.
LOW-8 `FffIndex::stats()` counts skipped-dir files: probe tree fff files=156/bytes=167 vs ignore 106/117 (diff = 50 `target/` files + `node_modules`; search correctly excludes them). Code unchanged (`fff_engine.rs:773-774`: fff 0.12 path is `pub(crate)`).
LOW-9 Rollback check-then-remove TOCTOU unchanged (`ops.rs:110-112` admits the race; simultaneous-replacement repro stays fixed).
LOW-10 Dotfile supplement starvation reproduced: `match` limit=3 and limit=10 over 100×`matchNNN.rs` + `.match.rs` return no dotfile; limit=200 does. Rank policy still needed.
LOW-11 Backup same-tick offer unchanged (`backup.rs:180` mark_saved post-write only, `:258` superseded=saved_secs.is_some()); pre-write intent record still required.
## Fuzz (release scratch, 0 panics; full run 264.5 s + seeded top-up 40 s)
| Category (oracle) | Cases | Failures |
|---|---|---|
| UTF-16 no-BOM text-like pools (detect+text+round-trip exact) | ~3,000/script/band | han/mixed/cjkext/emoji 17ch+ ≈0 (emoji pool 17-64: 95/2,993, 8-16: 71/3,063); kana pool = decile-ASCII ambiguity (probe: detect=Utf8, stream is valid ASCII; basic-46 kana + natural sentences exact at all lengths) |
| UTF-16 no-BOM uniform-codepoint adversarial | ~600/script/band | kana/han/cjkext/emoji/ascii ≈W13 rates; hangul 38-79% all bands (natural Korean sentence exact 16-400ch — detector relies on text-like stats, cf. LOW-5) |
| UTF-16+BOM both endian / UTF-8 any | 25,875 / 26,330 | 0 / 0 |
| Latin-1 (UTF-16 claims; exact-text in parens) | ~11,500/band | real claims 3 short/0 else (exact fails LOW-7); dense claims 443 short / 24 mid / 0 long (LOW-4) |
| SJIS natural sentences via encoding_rs (probe: 4 JP texts × 40B-4000B) | 20 streams | 0 UTF-16 claims, exact as Guessed(Shift_JIS) at every length |
| SJIS limited-alphabet pool soup (40 chars) + random-pair streams | 21,498 pure / 21,698 mixed10 / 21,602 mixed40 / 8,811+8,585 rand | claims 17.2% / 7.0% / 6.4% (rand 11.7%/12.6%); long8k 4,096ch 0/21,606 — short-input residual of LOW-4/5 family, not seen on natural text |
| SaveWatch vs literal TLA+Deleted oracle (clean-deleted consent, reload-when-clean) | 1,000,000 scen / 39,985,273 steps (5,227,599 clean-Deleted, 1,027,558 blocked saves, 1,075,114 clean-deleted reloads) | 0 divergences, 0 invariant fails |
| Coalescers vs FS simulation (empty/full/random init, Modified materialises) | 1,237,000 + 367,000 (seed 777) seqs | 0 / 0 divergences both twins |
| Trust recency oracle (unborn/retargeted/removed links) + legacy files | 6,000 scen / 358,461 queries; legacy 24 checks | 0 mismatches, 0 fail-open |
| JSONC mutations + comma bombs | 600,000 | 0 non-idempotent, 0 vs pre-fix algorithm; 20k/200k commas 0.18/2.4 ms |
| OS-watcher delivery (new-dir immediate, truncated1200, many200dirs) | ws 10 + ix 10 trials; 1,200-file dirs; 200 dirs×5 | existence 10/10 any-kind both bridges; truncated: ws RescanNeeded (999 Created pre-rescan), ix Rescan seen; many200: any-kind 1,200/1,200 (47 as Modified) |
| Index queries × fff/ignore (determinism/dup/limit0/exists/no-skipped/sorted/source) + cap delegation + engine id | 500 queries ×2 engines | 0 violations; cap=2 -> capped=true, engine=Ignore, still answers; `open_best` engine=Fff; paging/stats/dotfile probes as in Findings |
## Benches (Divan medians, loadavg ~4-6; W14-after -> W15, >20% flagged)
| Bench | W14 after | W15 | Verdict |
|---|---|---|---|
| ws watcher_coalesce_batch / _create_delete_all | 110.1us / 1.871ms | 111.8us / 1.801ms | PASS (+2% / -4%) |
| ws detect_1mb_utf8 / _utf16le / decode_1mb_utf8 | 39.77us / 1.681us / n/a | 39.66us / 1.642us / 2.317ms | PASS (encoding unchanged) |
| ws settings_load_jsonc / save_1mb_ack | 4.986us / n/a (W13: 4.299ms) | 3.134us / 7.419ms | settings fav PASS; save median +73% vs W13 flagged — fastest 4.181ms ≈ W13 median, disk/load noise, ≤20ms PASS |
| ix index_100k_warm | 279.7ms | 266.6ms | PASS ≤2s |
| ix quick_open fff p50/p95 | 8.915/19.868ms | 6.976/12.596ms | fav PASS ≤50/<150ms |
| ix quick_open ignore p50/p95 | 4.004/5.700ms | 3.713/5.670ms | PASS |
| ix rss_200k delta / watch_subscribe_ignore_100k | 20.3MiB / 81.5ms | 26.0MiB / 84.75ms | rss +28% flagged but ≤80MB PASS (VmRSS-of-process noise); watch +4% PASS |
## Ranked optimizations (estimates labelled)
1. Watcher scan aggregate budget + ancestor-cover skip + HashSet contains (LOW-F2 fix) — bounds convert latency per batch; nested-chain scan goes from O(depth×subtree) to O(subtree) (est., no prototype).
2. Coalescer chain cost (LOW-2): borrow-based slot checks / repair gating only with a characterization of the W12 repair conditions — chain 10k ws 15.4ms / ix 20.4ms at load ~5 (est. ->~5-8ms unmeasured, as W13).
3. Stats TTL test -> poll-until-deadline (LOW-F1); product code needs no change. Encourages keeping a >TTL exactness assert.
4. Encoding short-input policy (LOW-4/5/7 + SJIS pool-soup): owner A/B decision only — W14 showed the obvious gate trades ~3,085 dense-Latin-1 claims against ~8x kana/CJKext misdetect; natural-text streams are clean today.
5. fff stats skipped-dir subtraction (LOW-8) blocked on upstream FileItem path API; dotfile rank policy (LOW-10) and backup intent record (LOW-11) remain owner decisions.
## Owner notes
- Brief task 3 "every W13-failed category must be 0": met for the W13 MEDIUM categories on W13-comparable generators (SJIS natural 0 claims incl. 40-80B, trust 0, coalescers 0, SaveWatch 0, JSONC 0, watcher existence 10/10); not met — as in W13 itself — for the deferred LOW residuals (Latin-1 dense claims, short UTF-16, Guessed text exactness), quantified above rather than hidden. Limited-alphabet/uniform-codepoint soup generators (new here) fail more often and are reported separately from natural text.
- Workspace suite is green except LOW-F1 (586 passed / 1 failed in the full run; isolated reruns pass). If the gate must be strictly green before merge, land the LOW-F1 test fix first — it is test-only.
- Still-unapplied W14 doc proposals (ADR-0008 legacy seq=0 fail-closed, ADR-0010 stats TTL/skipped counting, PRD 090 §3 scan contract + §7 stats wording): not edited here (scope); add LOW-F2/F3 wording (per-batch scan budget, watch-error Rescan) whichever fixes land.
- Claims re-verified: clippy clean default + `--no-default-features`; `#![forbid(unsafe_code)]` + `#![deny(missing_docs)]` kept; no new non-test unwrap/expect/panic in the W14 diff (grep-verified); no public API changes in W14 beyond the `stats()` doc (`lib.rs:322`); no TLA changes in the W14 wave (SaveWatch.tla unchanged since W13, TLC 1202 states); `ops.rs delete_folder` (app wave `bd544e4`, not W14) was out of this review's scope. Scratch under `$HOME/cache/w11-ws-index` deleted after the run.