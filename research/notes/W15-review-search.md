# W15-review — re-check scode-search after the W14 fix wave

| Status | Done — **CHANGES NEEDED** (0 critical / 0 high / 1 medium / 3 low; carried PARTIAL: M5, L7) |
| Owner | W15 agent |
| Last updated | 2026-12-15 |
| Depends on | `research/notes/W13-review-search.md`, `research/notes/W14-fix-search.md`, `research/notes/W3-review.md` (standard), PRD 090 §5, 050 §6, 100 §2, 120 §3, `specs/tla/SearchCancel.tla` |

Method: read all `crates/scode-search` src/tests/benches + `SearchCancel.tla` + W13/W14 reports; fix commit `8a92115` + app merge `0ddd8ff` (`search_slice`) diffed; suites 5× `--test-threads=32` green; scratch fuzz (release, `$HOME/cache/w11-search`, deleted after) 331 s (below); TLC + mutations; Divan rerun @ load 7.8–11.2. Brief's `scode-wt-w11-search` worktree absent — executed in `scode-wt-w15-search` @ `2a44501` (contains W14 merges); read-only on code, only this report written+committed.

## Claims re-verified
| Claim | Verdict | Evidence |
|---|---|---|
| Crate tests/clippy/workspace | VERIFIED | `cargo test -p scode-search` 86 passed (11+5+1+23+31+9+6), `--ignored` 0 exist, clippy `-D warnings` clean; workspace 587 passed / 0 failed / 4 ignored (39 suites) |
| TLC all five green; SearchCancel 126/28 | VERIFIED | `run.sh` exit 0 (126 generated / 28 distinct); own mutations killed 4/4: Work-guard→`InflightBounded`, Enqueue-guard→`QueueBounded`, Ack-guards→`NoWorkerAfterCancelAck`, Cancel-clear→`NoEmitAfterCancel` |
| Deps/spec unchanged since W12 | VERIFIED | `cargo tree -p scode-search -e normal --depth 1` = W14 list (13; no nsh/tokio/lsp-types/nucleo); `git log 2c82cb7..HEAD -- specs/tla/SearchCancel.tla` empty |

## Fix verification (W13 findings vs W14 dispositions)
| Finding | Verdict | Evidence |
|---|---|---|
| L1 explicit symlink-file root, index path (LOW, CLOSED) | VERIFIED | `text.rs:850-884` root exception (exact `:857`, hidden-canonical `:868`, symlink-canonical `:884`), `listing_root_spelling` `:927`, wired `:969,990,1016`; docs `text.rs:18-21,107`, `structural.rs:287`. Tests `tests/w14_regressions.rs` (6) assert walker-oracle counts + negative control — not tautological; sensitivity re-proven in scratch worktree @ `8a92115^`: 5 FAILED (0/1 ×4, 8/4 dir-root), control passed, exactly W14's stash proof |
| M5 100k p50 worst-case (DEFERRED) | PARTIAL holds | No bigram/posting (grep: 0 hits in src); worst-index p50 med 596 ms vs 400 ms budget (p95 ≤750 ms < 1.5 s gate) — deferral (PRD-named index = architecture call) stands |
| L7 language coverage (DEFERRED) | PARTIAL holds | `Cargo.toml:20` still `tree-sitter-rust, tree-sitter-json` only; enabling grammars = dependency decision, stands |
| Pool worker-panic latent (DEFERRED note) | Holds | `pool.rs:311` `work()` still uncaught (producer `:272`, emit `:348` caught); fuzz found no public trigger (panic battery 23/0) |
| Structural `fs::read` (DEFERRED info) | Holds | `structural.rs:1325` `fs::read` after metadata check; len rechecked `:1329` — allocation transient under race only, no reproducer |
| `specs/tla/README.md` "four configs" (DEFERRED) | Holds | `:21-22` still says four (tree has five, all green); W14 amendment text still accurate |

## Findings
### MEDIUM
M1 **`search_slice` ignores cancellation during delivery (new API, app merge `0ddd8ff`).** Delivery loop `text.rs:1555-1570` has no per-match `is_current` check (cf. disk `EmitState` `text.rs:1061`), never calls `acknowledge()` on the cancel path (cf. `pool.rs:429`), counts only `true`-returned matches (disk counts before `on_match`, `text.rs:1076`), and calls `on_file_done` after cancel — violating `lib.rs:22-24` + `MatchSink` docs `text.rs:745`. Reproducer (fuzz cancel cat, 30-match file, sink cancels on 1st `on_match`): return-true → disk delivered=1/done=0/ack=true/rep=1 vs slice delivered=30/done=1/ack=false/rep=30; return-false k=5 → delivered both 5 but slice rep.matches=4 vs disk 5, ack=false. 4,080 slice failures / 0 disk failures. Fix: mirror `EmitState::emit_file` in the slice loop (check `is_current` before each delivery, increment before `on_match`, `acknowledge()` if cancelled, suppress `on_file_done` on cancel/false) + slice-vs-disk cancel regression tests.
### LOW
L1 **`search_slice` delivers `max_results+1`, wrong truncated at exactly-cap.** Worker `Collector` deliberately collects cap+1 as a probe (`text.rs:1694,1738`); disk trims at emission (`text.rs:1070-1076`), slice delivers all collected (`text.rs:1555-1564`) and sets `truncated` at `collected_len >= cap` (`:1569`). Reproducer (8000-line file): cap=1 → slice 2 matches (disk 1); cap=100 → 101; cap=8000 (=total) → slice truncated=true, disk=false. 1,295 caps-cat slice failures. Impact: app `search_workspace` (`crates/scode-app/src/search.rs:246`) can exceed `q.max_results` by 1 per dirty-buffer search. Fix: stop delivery at `max_results`; `truncated := sink.truncated() || collected_len > max_results`; add exact-cap + cap=1 slice tests.
L2 **`listing_root_spelling` can miss the effective root → permissive fallback leaks policy.** Bounded ancestor scan `text.rs:934` (`take(64)`) and any-strip fast path `:928` leave `effective_root=root`, after which strip-fail returns allow (`text.rs:890-893`). Reproducers: (a) root `spacer/../tree`, 70 outside listing entries first → index admits `.hdir/d.txt`+dirlink descendant (tree matches 4 vs walker 2, follow=false); (b) mixed-spelling listing (`spacer/../tree/dirlink/a.txt` entry) → admitted (3 vs 2). Normal single-spelling listings unaffected (matrix 7,453 cases / 0). Fix: on strip-failure fall back per-path (canonicalize that path's ancestors) instead of one bounded scan, or drop the `take(64)`/any shortcut when no strip succeeds for a path.
L3 **Canonical-root exception admits a same-name, same-target symlink in another directory.** `text.rs:884`: same file name + canonicalizes to root's target ⇒ allowed with follow=false. Reproducer: root `t1/link.txt→real/file.txt`, listing also has `t2/link.txt→real/file.txt` → index searches both (2) vs walker 1. Fix: additionally require canonical parent equality (path's canonical parent == root's canonical parent), or compare `symlink_metadata` dev/ino of path vs root. Exotic listings only.
## Fuzz (scratch release harness, 331 s wall; W13's failing category was symlink/L1 — original matrix now 0, but L2/L3 are new-code probe failures in that category)
| Category | Result |
|---|---|
| rg differential vs `rg --json` lines + first-submatch spans, workers 1/2/4 (literal incl metachars, smart-case incl classes/properties, whole-word lit+regex, CRLF, unicode) | 11,677 cases (literal 5,787; regex 5,890; smart-regex 1,956; whole-word 2,955; CRLF 11,236); **0 failures**; same-bytes `search_slice`==disk at default cap |
| Cancel vs no-cancel baseline (index sorted-prefix w1/2/4, sink-cancel k=0…, timer, hammer, sink-panic joins) | 20,771 cases / **0 disk failures**; sink-panic joins 4,196 ok; `search_slice` cancel 4,080 = M1 |
| Caps incl 0 + dense 8000-line file; binary; non-UTF8; oversize | 12,458 cases / **0 disk failures**; `search_slice` 1,295 = L1 |
| Symlink/hidden walker/index/structural (9 root kinds × follow × spelling × w1/2/4 + relative roots + structural root) | 7,459 cases, 3 failures = L2/L3 probes only; matrix 0; relative/spacer roots + structural symlink root pass |
| ast-grep rules (stopBy neighbor/end, field, regex alias, unknown top/nested, fuel) | 81,783 checks / **0** (ok 44,301; expected Err 23,852; YAML-Err 13,629); neighbor=0 vs end=2 discriminates stopBy; end+field fuel probe 2,000 lets/200k → Ok 0 in 23 ms |
| Palette unicode (ASCII-fold vs per-char oracle) | 12,110,220 queries / 472,298,463 item-checks / **0** |
| Panic battery + TLC mutations | 23/0 (invalid patterns/globs, ∩-byte patterns, workers/cap extremes incl `usize::MAX`, deep dirs, YAML nesting 100/1000/10000 subprocess, bogus apply-plan); TLC mutations 4/4 killed |
## Benches (Divan rerun, release; W14-after → W15 batch-p50 median; load 7.8–11.2 on 6 cores — walker flags load-attributed, palette control unchanged)
| Bench | W14 after | W15 | Verdict |
|---|---|---|---|
| 100k worst-index first (p50 400 ms / p95 1.5 s) | 770 ms | med 596 ms (564–739), p95 ≤750 | PASS vs W14; M5 (p50 budget) stands |
| 100k worst walker first | 486 ms | med 384 ms, p95 ≤1,058 ms (one batch p95 3,461 outlier) | PASS |
| 100k full literal / full regex | 1,362 / 2,799 ms | med 1,800 / 1,769 ms | literal FLAG load +32%; regex PASS |
| structural 10k full / first | 226 ms / 0.902 ms | med 313 ms / 2.803 ms | FLAG load (budgets 8 s / 300 ms met) |
| palette 10k / cancel 100 MB / 100k first | 0.218 ms / 1.170 ms / 0.809 ms | 0.217 ms / med 3.637 ms / 0.836 ms | palette+first PASS; cancel FLAG load |
## Ranked remaining optimizations (estimates labelled)
1. M1+L1: rewrite `search_slice` delivery to mirror `EmitState` (correctness; est. ~20 lines + tests; also drops the cap+1 over-delivery).
2. M5: bigram/posting candidate dispatch for worst-index (measured p50 596 ms vs 400 ms budget; est. only — PRD-named path, the remaining budget-edge item).
3. L2/L3: per-path spelling fallback + parent-canonical check in `index_path_allowed` (correctness at exotic spellings; est. small, one `canonicalize(root)` already paid).
4. Pool worker-panic hardening `pool.rs:311` (catch_unwind→record_error+empty result; est. small; owner note below).
5. Replace hand SmartScan with `regex-syntax` AST analysis (exact upstream mirror, deletes drift risk; est. µs/query).
## Owner notes
- PRD: W14's proposed amendments (090 explicit-root index wording; SearchCancel prefilter traceability) remain accurate; add "slice search applies the same cap/cancel emission rules as disk search" once M1/L1 fixed. `specs/tla/README.md:21` still says four configs, and its SaveWatch counts (932/283) no longer match the green run (6,564/1,202).
- Latent (not counted, no public reproducer): pool `work()` panic at `pool.rs:311` would strand the dispatcher (`received >= total` never met, `pool.rs:374` even after cancel); W13/W14 hardening proposal stands.
- Info: `search_slice` clones every `FileMatch` for delivery (inherent to owned-sink API); walker cross-worker order nondeterministic by design (prefix property verified on sorted index path). Scratch `$HOME/cache/w11-search{,-target}` deleted after this review.