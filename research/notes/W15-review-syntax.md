# W15-review-syntax — re-check of scode-syntax + scode-languages after the W14 fix wave

| | |
|---|---|
| Status | Done — **PASS** (0 critical / 0 high / 0 medium / 3 low) |
| Owner | W15-review-syntax agent |
| Last updated | 2026-12-15 |
| Depends on | `research/notes/W13-review-syntax.md`, `research/notes/W14-fix-syntax.md`, `research/notes/W3-review.md`, `docs/prd/050-syntax-intel.md`, ADR-0007, ADR-0011 |

Verdict: **PASS** (no critical/high/medium; lows below). All W14 closures verify in merged code with discriminating regression tests, and no W14-introduced correctness bug was found by suites, targeted probes, or differential fuzz.
Method (TMPDIR=$HOME/cache/tmp, CARGO_TARGET_DIR=$HOME/cache/w11-syntax-target; provided worktree @2a44501, branch `opt/w15-syntax` — the brief's `scode-wt-w11-syntax` no longer exists): `cargo test -p scode-syntax -p scode-languages` 58 passed/1 ignored, clippy `-D warnings` clean, suites 5× `--test-threads=32` clean, `cargo test --workspace --no-fail-fast` **587 passed/0 failed/4 ignored**, TLC 5/5 green; ignored p95 probe failed once at load ~18 (p95 10.08 ms, median 251 µs) and passed on rerun at load ~10 (median 183 µs, p95 3.74 ms ≤8 ms, max 21.8 ms) — load tail, not a median regression (bench below). Crates diff `dad0bdc..HEAD` is only the W14 fix plus the app wave's `has_error` in document.rs and acceptance tests (no lib/engine/pack/token/TLA changes in these crates).

## Fix verification: W13 findings -> W14 fixes in merged code

| Finding | Verdict | Evidence (regression test meaningful?) |
|---|---|---|
| W13 F1 MEDIUM ancestry O(depth²) | VERIFIED | `inside_string_or_comment` document.rs:429-442 descends root-to-offset (`goto_first_child_for_byte`); semantics checked against vendored tree-sitter 0.27.3 `tree_cursor.c` (visible-child descent; string/comment kinds are visible named nodes). Tests acceptance.rs:1275 (JSON depth 875) and :1303 (Rust depth ~1500) assert exact constructed pairs + ≤25 ms release — discriminating (pre-fix 31.7/262 ms per W14). Unit oracle document.rs:1930 compares vs the old parent-walk at every byte of 7 string/comment/error fixtures. Probes: warmed medians 115-207 µs, fresh medians ≤3.27 ms (deep cases); oracle/fuzz correctness 0 (below). Residual cold-collection cost is L1, pre-existing expanding-window code, not the ancestry walk. |
| W13 F2 MEDIUM seeded-error sexp divergence | VERIFIED | Redo at document.rs:981-987: seeded parse landing on `has_error()` root is redone fresh (seeded kept only if redo returns None); clean seeded results keep one parse; `parse_count` +1 documented :1602-1604. Test acceptance.rs:1335 asserts the fresh fixture really has ERROR, then sexp+tokens vs fresh — discriminating. Fuzz: position sweep 1,850 cases (1,454 error landings) 0 sexp diffs; edited phase 36,032 trials / 69,199 error landings 0 sexp diffs. No new bug: changed-ranges computed after the redo assignment, parse-failure restore unchanged (:989-992). |
| W13 F3 LOW pending folds/brackets | VERIFIED | Guards folds_in document.rs:1309-1311, brackets_at :1406-1408 (bounds check first :1400-1405), both documented reparse-first. Tests acceptance.rs:1368/:1413 assert non-empty/pair before, empty/None while pending, restored after — discriminating for both paths they cover; edited fuzz checked pending guards on both languages after every recorded edit (0 fails). Engine-path residual is L2. |
| W13 doc-wording residual | VERIFIED | Highlight docs document.rs:1086-1088 and :1112-1116 now scope the per-token deadline to the collect phase and state first-touch block computation runs to completion. Doc-only. |
| W11/W12 verified fixes (seam priority, tiny-budget slicing, cache capacity) | VERIFIED (no regression) | Acceptance suite green including those tests; brackets fuzz (oracle + fresh/reverse consistency, 2,075,635 checks) 0 correctness fails; corrected slice fuzz (gated shapes included) 0 concat mismatches. |
| DEFERRED same-length desync (W11 LOW-2) | Deferral holds | Length-only check document.rs:949-951; `InputEdit` carries bytes/points, no text/hash, so same-length unrelated text is undetectable in-core — caller contract as documented. Fuzz desync probes (wrong-length Err, pending kept, correct reparse fresh-equal) 0 fails. |
| DEFERRED engine cache index (W12 opt#2) | Deferral holds | Lookup still linear `rposition` engine.rs:235 over the per-doc deque; saving still unmeasured. (L2 below is a different, pending-window issue at the same lookup.) |
| DEFERRED register_pack budget (owner) | Deferral holds | Bench median 23.87-24.78 ms vs ≤5 ms PRD 050 §8 — unchanged; needs lazy/aspect registration or budget amendment, not micro-work. |

## Findings by severity

- L1 LOW — cold first-call `brackets_at` on deep Rust closing carets is the thin-margin path (pre-existing expanding-window collection, document.rs:1476-1514: tokens recollected from scratch at each radius doubling). Reproducer (release probe, load ~10): `"fn f() {".repeat(2000) + "}".repeat(2000)`, caret 17202, median-of-3 fresh first calls = 14.9 ms (warmed same caret ≤0.35 ms; 294 cold checks across n=1400-2000/m=n,n/2,0 + JSON, max 14.9 ms, 0 >25 ms). In the main fuzz at load 17-20 one fresh-median classification crossed 25 ms (raw 28.5 ms, rust nested-fn off=12364) — consistent with this ~15 ms cold class amplified by load, not reproduced >25 ms in targeted hunts. Fix: reuse/extend the previous window's token collection instead of restarting QueryCursor per doubling (estimate, unprototyped); the ≤25 ms criterion held in all targeted hunts at load ~10.
- L2 LOW — `HighlightEngine` cache can serve a stale complete batch while edits are pending, bypassing Document's pending guard. Engine doc requires reparse-first (engine.rs:206-210) and the cache lookup is revision-keyed only (:235); `edited()` does not bump revision. Reproducer (scratch probe): engine highlight (complete, 4 tokens) → `document_mut().edited(insert)` → direct `Document::highlight` = incomplete/0 tokens, but `engine.highlight(same range)` = complete/4 tokens identical to the pre-edit batch. Pre-existing (engine untouched by W14), documented contract, and no in-repo caller violates it (app reparses via `ensure_syntax` before Document highlight; engine has no non-test caller). Fix: check `pending_edit_count()` before the cache lookup and fall through to `Document::highlight`'s pending refusal.
- L3 LOW — `has_error()` rationale is stale after F2, and its sole caller pays a duplicate fresh parse on every error reparse. Doc document.rs:1610-1616 says app callers fall back to fresh open because seeded recovery "can diverge"; reparse now redoes seeded-error parses fresh (:981-987), so the app reopen (crates/scode-app/src/features.rs:90-99) is redundant except as belt-and-braces for redo-failure: clean→error transitions parse 3× app-side (seeded+redo+open), steady error parses 2× (fresh+open). Correctness unaffected (fresh open equals fresh parse). Fix: reword the doc to the redo-failure fallback (or drop the app reopen) — owner/app decision, no syntax-crate change required for correctness.

## Fresh-eyes on the W14 new code (other axes)

No new-code panics found: bogus probes (`brackets_at(u32::MAX)` Err, huge/clamped ranges, out-of-range `input_edit` Err, manually corrupted `InputEdit` bytes dropped with pending=0) recorded 0 panics, and fuzz phases ran 426 s with no crash. No races/deadlocks: suites 5× at `--test-threads=32` clean; new code is single-threaded (local TreeCursor, scoped RefCell cache borrows, guards placed before cache borrows). No resource leaks: the F2 redo drops the seeded tree on assignment (:987), cursors are per-call, caches are cleared on `edited`/`reparse` as before; grep shows no threads/locks/`std::fs`/`Command` in either crate's src (only `RefCell` caches) — TOCTOU surface nil, `#![forbid(unsafe_code)]` kept in both. Error paths: desync keeps pending edits (fuzz-verified), redo-failure keeps the seeded tree (:981-987), parse failure restores the old tree. API: no signature changes from the W14 syntax fix; behaviour changes (pending guards, `parse_count` redo semantics) are documented at the methods; `has_error` is documented (see L3). Spec/TLA: no TLA changes in the crates diff; TLC 5/5 green (DocSync, ExtRpc, LspSync, SaveWatch, SearchCancel). PRD 050 acceptance #1 (incremental == fresh) now holds as written per the edited fuzz below.

## Fuzz (scratch crate under $HOME/cache/w11-syntax/fuzz, release; main 326 s + corrected reruns 100 s + targeted hunts; deleted after)

Highlight budgets (deep unclosed JSON `[`×N, deep-closed JSON, Rust nested blocks/parens, huge first lines; budgets 200 µs-25 ms): 19,448 cases/calls — 0 progress/correctness fails, raw >25 ms = 3, sustained (fresh-median-of-5) >25 ms = 0, max 41.6 ms, median 0.525 ms, p95 5.51 ms.
Slice concat + folds (corrected reruns): S2 14,003 cases / 24,600 tiny-budget (200 µs-5 ms) slice calls vs generous-sliced reference (merged tokens), incl. 1,705 multi-call gated references — 0 concat mismatches, 0 progress fails, 0 sustained >25 ms. (The first S run misclassified 2,538 gated docs whose single generous call is incomplete by design — a capped block stops the batch at its segment end, highlight docs :1086+ — and was superseded by S2's sliced reference.) Folds: main 6,057 cases timing max 24.1 ms, fresh-equality and `folds()==folds_in(full)` 0 fails; the first sane-check wrongly required disjoint folds (nested folds legitimately nest, acceptance.rs:342-355) and was superseded by a corrected disjoint-or-nested/whole-line rerun: 6,398 cases, 0 fails, raw >25 ms = 4 load spikes, sustained 0.
Brackets (deep/incomplete shapes vs construction oracle, string/comment fixtures vs independent scanner oracle, random soup fresh-vs-warmed/reverse consistency): 2,075,635 checks / 1,144,355 timed calls — correctness 0 everywhere (every W11/W13 bracket category), raw >25 ms = 5 with 1 fresh-median classification at load 17-20 (see L1; targeted warmed hunt 546 carets max median 0.346 ms, cold hunt 294 checks 0 >25 ms).
Edited/reparse (multi-call `edited()` with per-edit or gap reparse, error-start trees, `/*`-introducing edits, desync probes): 36,032 trials / 15,902,592 checks — sexp 0, tokens 0, folds 0, brackets 0, pending-guard 0, desync 0; `parse_count` +1 per reparse incl. redo paths; deterministic F2 sweep 1,850 cases/1,454 error landings 0 diffs; oracle fixtures 485 checks 0. Categories that failed in W13 (brackets timing class, sexp divergence) are 0 as sustained/reproduced failures, with the L1 cold-margin caveat at load 17-20.

## Benches (Divan, release; W15 two runs at load ~10 vs W14 after run1/run2 medians)

| Bench | W14 after r1/r2 | W15 r1/r2 median | Δ (r2 vs W14 r2) | Budget |
|---|---|---|---|---|
| initial_highlight_1k_lines | 6.383 / 3.702 ms | 2.794 / 2.762 ms | −25% | ≤30 ms PASS |
| incremental_reparse_1char_1k | 400.8 / 301.2 µs | 328 / 266.7 µs | −11% (r1 +9%) | p95 probe PASS (rerun) |
| fold_query_1k | 773.3 / 768.5 µs | 686.5 / 642.4 µs | −16% | ≤1 ms PASS |
| fold_query_1k_viewport | 174.4 / 131.1 µs | 122.4 / 120.2 µs | −8% | — |
| register_pack | 29.22 / 28.45 ms | 24.78 / 23.87 ms | −16% | ≤5 ms MISS (owner) |
| highlight_slice_budget_respected | 530.3 / 456.3 µs | 448.9 / 435.5 µs | −5% | 1 ms slice PASS |
| edited_record_only_100 | 111.6 / 112.9 µs | 112.2 / 105.8 µs | −6% | — |
| brackets_at_1k | 480.7 / 380.7 ns | 350.5 / 360.5 ns | −5% | cache-hit path |
| input_edit_at_end_1k | 30.36 / 37.58 µs | 22.54 / 21.94 µs | −42% | — |

No sustained regression >20%: every W15 run2 median is at or below both W14 after-medians; the only >20% move vs a single W14 run is the r1 incremental_reparse median (+9% vs W14 r2, −18% vs W14 r1) under load, with fastest times stable (e.g. initial_highlight fastest 2.553 ms r2, register_pack fastest ~22.1 ms both runs). `register_pack` remains ~24 ms vs the 5 ms budget (owner deferral above).

## Ranked remaining optimizations

1. `register_pack` ≈24 ms vs ≤5 ms budget — lazy/aspect registration or budget amendment (owner; measured, unchanged since W11).
2. Cold expanding-window bracket collection (L1): reuse tokens across doublings instead of restarting the query sweep per radius (measured worst cold median 14.9 ms deep-Rust vs 0.35 ms warmed; saving estimate unprototyped).
3. Engine pending-window cache bypass (L2): one `pending_edit_count()` check before the :235 lookup (trivial; closes the only stale-result path found).
4. Block-token cache LRU eviction instead of stop-retaining at the cumulative 1 MiB cap — a >300 KB deep-and-token-dense doc sliced at tiny budgets may recompute later blocks per slice (estimate; S2's 14,003 sliced cases including gated shapes showed 0 correctness/progress issues).
5. Engine cache index key→slot (engine.rs:235) — saving still unmeasured; deferral stands.

## Owner notes

- W12/W14-proposed PRD 050 amendments remain unapplied (budget/empty-batch wording, block-drop determinism, same-length desync contract, folds_in partiality + the new pending guards, register_pack budget) — one docs pass can now also record L2's engine pending contract or its fix.
- L3's duplicate app-side fresh open on error reparses is app-crate work if the owner wants the parse saved; syntax-side only the `has_error` doc needs rewording.
- Timing caveat: VM load averaged ~10-20 (parallel W15 worktrees on 6 cores) during fuzz/benches/probes; every timing classification above rests on median-of-5/fresh-repeat validation plus targeted hunts, and effect sizes for the verified fixes (31 ms→0.12 ms JSON caret, 262 ms→0.38 ms Rust caret warmed medians) are far above that noise floor.
- This review edited no code/docs except this report; scratch under $HOME/cache/w11-syntax was deleted after the run. No subagents were started.