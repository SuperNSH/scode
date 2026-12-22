# W16-review — re-check scode-search after the W15 fix wave

| Status | Done — **PASS** (0 critical / 0 high / 0 medium / 3 low) |
| Owner | W16 agent |
| Last updated | 2026-12-15 |
| Depends on | `research/notes/W15-review-search.md`, `research/notes/W15-fix-search.md`, `research/notes/W3-review.md`, PRD 090 §5, 050 §6, 100 §2, 120 §3, `specs/tla/SearchCancel.tla` |

Method: read diff `7ffe832` + all `scode-search` src/tests/benches; suites 5x `--test-threads=32`; scratch release fuzz 330s (`$HOME/cache/w11-search`, deleted after); TLC + 4 mutations; Divan rerun at load 6.3–6.6. Brief worktree `scode-wt-w11-search` absent — executed in `scode-wt-w16-review-search` @ merge `3e07ac7` (+later W16-app docs); read-only on code, only this report written+committed.

## Claims re-verified
| Claim | Verdict | Evidence |
|---|---|---|
| Crate tests/clippy | VERIFIED | `cargo test -p scode-search -p scode-index --no-fail-fast` 96+46 passed/0 failed (search 11+5+1+23+31+9+6+10), `--ignored` rss 1 passed; clippy `-D warnings` + fmt `--check` clean |
| Suites 5x `--test-threads=32` | WEAK | `scode-search` green 5/5; `scode-index` integration failed 3/5 on stats-TTL test (L3 below) |
| Workspace / TLC all five | VERIFIED | workspace 615 passed/0 failed/4 ignored (40 suites); TLC exit 0 — DocSync 363/114, ExtRpc 848/227, LspSync 13,701/2,461, SaveWatch 6,564/1,202, SearchCancel 126/28 |
| Deps unchanged | VERIFIED | `cargo tree -p scode-search -e normal --depth 1` = W15 list (13; no nsh/tokio/lsp-types/nucleo); `SearchCancel.tla` last touched `c5f8d87` (W9) |

## Fix verification (W15 findings vs W15-fix dispositions)
| Finding | Verdict | Evidence |
|---|---|---|
| M1 slice cancel (MEDIUM CLOSED) | VERIFIED | `text.rs:1675` per-match `is_current`, count-before-`on_match` (`:1685`), `acknowledge()` (`:1694`), no done after cancel/false on nonempty files; 4 `m1_*` tests assert disk-oracle counts/done/ack. Sensitivity re-run here: all 10 w15 tests FAILED on pre-fix `f0a8ac0` (scratch worktree) — meaningful, not tautological |
| L1 slice cap (LOW CLOSED) | VERIFIED | cap check before delivery `text.rs:1679`, `truncated_by_cap`; tests cap=1/100 and exactly-at-cap-8000-not-truncated |
| L2 root spelling (LOW CLOSED) | VERIFIED | `root_listing_ancestor` `text.rs:873`, per-path fallback `:936`, unbounded `listing_root_spelling` `:1022`; tests 70-outside-entries + mixed-spelling |
| L3 impostor symlink (LOW CLOSED) | VERIFIED | `canonical_parent` `:837`, `is_explicit_canonical_root` `:854`, uses `:950/:969/:1035`; test + fuzz impostor permutations |
| LOW-F1 stats-TTL test (LOW CLOSED) | WEAK | poll `index_integration.rs:315-330` keeps exact 1->5001 asserts, but still flakes at threads=32 (L3) |
| M5 worst-index p50 (carried PARTIAL) | PARTIAL holds | no bigram/posting in src; bench median 404ms vs 400ms p50 budget (p95 <=522ms << 1.5s gate) — deferral stands |
| L7 languages (carried PARTIAL) | PARTIAL holds | `Cargo.toml:20` still `tree-sitter-rust, tree-sitter-json` only — dependency decision |
| Pool panic / structural `fs::read` / README "four" | DEFERRED holds | `pool.rs:311` `work()` uncaught (producer `:272`, emit `:348` caught; no public trigger found); `structural.rs:1325` read, recheck `:1328` (transient only); `specs/tla/README.md:21` still "four configs" (five green) |

## Findings
### LOW
L1 **Timer-cancelled `search_slice` calls `on_file` (+ `on_file_done([])`) after `cancel()` returned.** Collect-before-emit (`text.rs:1630-1642`) has no `is_current` check before `sink.on_file` (`:1643`), unlike pool suppression on disk; cancel during collection leaves `collected` empty, the `:1675` loop runs zero times and `:1692` calls done — against the `on_file_done` doc (`text.rs:745`). Reproducer (fuzz `cancel-timer-slice`): 4MB slice, other-thread cancel at 2ms, sink records `is_cancelled()` at `on_file` → slice 80/80 trials, disk 0/80; zero matches after cancel and counts/ack correct (hence LOW). Fix: check `is_current` before `on_file` (ack + cancelled report, no sink calls); also decide the shared last-match done edge in all emitters (`text.rs:1188`, `:1692`, `structural.rs:1079` call done after a cancel raised inside the final `on_match`).
L2 **Multi-file text `truncated` is race-dependent at exact file-boundary caps.** `Collector::matched` stops a later file at `emitted_global >= cap` (`text.rs:1827`) with empty items; emitter needs non-empty items to set truncated (`text.rs:1155`). Worker-before-emission → truncated=true; worker-after → empty file slips through, truncated=false. Reproducer (fuzz `caps`): 3×100-line files, cap=100/200 → 25/~120 boundary trials wrong in the full run (22–34 per rerun), always `delivered=100 truncated=false`; other caps deterministic. Structural unaffected (per-file cap only, `structural.rs:1375`). Fix: existence probe — at global cap the worker collects at most 1 further match (or returns a truncated-candidate flag) so the emitter sets truncated iff another match exists.
L3 **LOW-F1 fix WEAK: stats-TTL test still flakes under `--test-threads=32`.** Deadline assert `index_integration.rs:321` fired 3/5 combined runs (+1/2 index-only): `stale bytes 10s after resize+TTL: IndexStats{files:1, bytes:1, complete:true}` — picker `f.size` (`fff_engine.rs:938-942`, TTL refold `:275/:929`) had not observed the 1->5001 resize in 10s under 32-thread oversubscription on 6 cores. Default-thread/isolated runs pass; product TTL logic unchanged. Fix (owner choice): longer/load-aware deadline or serialize this test, or refresh picker sizes on refold.

## Fuzz (scratch release harness, 330.1s; W15-failing scripted categories now 0 — timer/boundary probes above are new)
| Category | Result |
|---|---|
| rg differential (`rg --json` lines + first-submatch span text/byte-start; literal metachars, smart-case lit+regex incl. classes/property, whole-word lit+regex, CRLF, unicode; slice + workers 1/2/4 per file and per dir) | 270 cases / **0** |
| Slice-vs-disk scripted cancel/caps (cancel/false in on_match/on_file/on_file_done, trunc-flag, pre-cancelled; caps 0,1,2,3,5,7,30,100,MAX; dense/empty/nomatch/binary/CRLF/oversize) | 242,180 cases / **0** |
| Cancel prefix (index sorted baseline + walker subset, workers 1/2/4) and sink-panic joins (panic in on_file/on_match/on_file_done, threads back to baseline) | 225 + 80 cases / **0** |
| External timer cancel 2ms on 4MB | disk 80 trials 0 callbacks-after; **slice 80/80 on_file-after-cancel = L1** |
| Caps (dense-8000 slice+disk; multi-file index incl. 0/200/MAX, workers 1/2/4) | 741 cases / **25 = L2 only** |
| Symlink/hidden walker-vs-index (spellings incl. relative/`spacer/../`, follow × workers, padded-70/mixed/reversed listings, explicit file roots, L3 impostors) + structural walker-vs-index | 188 cases / **0** |
| ast-grep rules (stopBy neighbor/end inside+has, field condition/consequence, `regex:` alias + `matches:`, unknown top/nested, top-level field/stopBy rejected at search, fuel pattern16 + relational-has) | 40 checks / **0** |
| Palette unicode (ASCII-fold vs per-char oracle) | 3,609,204 check cases (3,602,000 queries × 160 items) / **0** |
| Panic battery (invalid/100k/deep patterns, deep-regex/YAML subprocess, workers/cap MAX, deep-120 dirs, invalid-UTF8/binary, bogus apply plans) | 36 cases / **0 panics** |
| TLC mutations (scratch copies of SearchCancel) | orig 126/28 green; **4/4 killed** on target invariant: Work guard→`InflightBounded`, Enqueue guard→`QueueBounded`, Ack drain guards→`NoWorkerAfterCancelAck`, Cancel clear→`NoEmitAfterCancel` |

## Benches (Divan batch-p50 medians rerun @ load 6.3–6.6; W15-fix "after" → W16; flag >20%)
| Bench | W15-fix after | W16 | Verdict |
|---|---:|---:|---|
| 100k worst-index first (p50 ≤400ms / p95 ≤1.5s) | 425.740ms | 403.913ms (p95 ≤522ms) | PASS vs W15 (−5.1%); M5 budget edge stands |
| 100k worst walker first | 285.206ms | 327.957ms (p95 ≤1,345ms) | PASS (+15.0%) |
| 100k first results | 0.604ms | 0.670ms | PASS (+10.9%) |
| 100k full literal / full regex | 1,049.935 / 979.251ms | 924.471 / 907.273ms | PASS (−11.9% / −7.4%) |
| structural 10k full / first | 175.192 / 0.768ms | 202.699 / 4.937ms | full PASS (+15.7%); first FLAG load (+542.8%, p95 ≤11.5ms vs 300ms budget) |
| palette 10k (control) / cancel 100MB | 0.199 / 1.148ms | 0.208 / 2.998ms | palette PASS (+4.5%); cancel FLAG load (+161.1%, p95 ≤11.2ms vs 50ms) |

## Ranked remaining optimizations (estimates labelled)
1. L2 probe-match truncated fix (correctness; est. small — one collector branch).
2. L1 pre-`on_file` cancel check in `search_slice` (correctness; est. ~5 lines + timer regression test).
3. M5 bigram/posting candidate dispatch for worst-index (measured 404ms vs 400ms budget; est. only — PRD-named architecture call).
4. Pool `work()` catch_unwind hardening `pool.rs:311` (latent; est. small, unchanged proposal).
5. Hand SmartScan → `regex-syntax` AST analysis (drift risk only; est. µs/query, unchanged).

## Owner notes
- PRD 090 §5 slice sentence + SearchCancel collect/prefilter traceability (W15-fix owner items 1–2) still pending; add L1/L2 semantics once fixed. `search_slice` doc should state collect-before-emit and matcher-error-before-`on_file` (matches disk; pre-W15 slice called `on_file` first).
- `specs/tla/README.md:21` "four configs" still wrong (five green); SaveWatch counts (932/283) stale vs green run (6,564/1,202). The TLA models match emission only — L1's on_file-after-cancel sits outside `Emit` scope.
- Index listings truly outside the root keep the permissive fallback by design: a listing for a file root containing siblings searches siblings — scoping an index to its root remains the caller's choice.
- Latent (unchanged, no public reproducer): pool worker panic `pool.rs:311`; structural read bounds only after allocation (`structural.rs:1325/:1328`).