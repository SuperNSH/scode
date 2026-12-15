# W13-review-syntax — re-check of scode-syntax + scode-languages after the W12 fix wave

| | |
|---|---|
| Status | Done — **CHANGES NEEDED** (0 critical / 0 high / 2 medium / 1 low) |
| Owner | W13-review-syntax agent |
| Last updated | 2026-12-15 |
| Depends on | `research/notes/W11-review-syntax.md`, `research/notes/W12-fix-syntax.md`, `research/notes/W3-review.md`, `docs/prd/050-syntax-intel.md`, ADR-0007, ADR-0011 |

Verdict: **CHANGES NEEDED**. All three W12 fixes verify (bracket seam priority, canonical-block tiny-budget slicing, capacity-counted bracket cache), but fresh-eyes/fuzz found two mediums: a quadratic `brackets_at` ancestry walk on deep trees (F1) and an incremental-vs-fresh sexp divergence when an edit introduces an error (F2; tokens/folds/brackets unaffected in 30k trials).
Method (TMPDIR=$HOME/cache/tmp, CARGO_TARGET_DIR=$HOME/cache/w11-syntax-target; worktree `scode-wt-w13-syntax`@ac3d103, both crates byte-identical to the W12 fix commit dad0bdc): `cargo test -p scode-syntax -p scode-languages` 52 passed/1 ignored (3+32+17), clippy `-D warnings` clean, release `--ignored` p95 probe median 194.8 µs/p95 1.221 ms/max 13.79 ms (500 samples, ≤8 ms PASS), suites 5× `--test-threads=32` clean, `cargo test --workspace --no-fail-fast` **542 passed/0 failed/3 ignored**, TLC 5/5 specs green; grep: `#![forbid(unsafe_code)]` in both crates, no threads/locks/`std::fs`/`Command` in src, no non-test `unwrap`/`expect`/`panic!` in document.rs above its tests.

## Fix verification: W11 findings -> W12 fixes in merged code

| Finding | Verdict | Evidence (regression test meaningful?) |
|---|---|---|
| W11 MEDIUM-1 bracket seam priority | VERIFIED | `prioritized_bracket_result` document.rs:591 decides candidates in priority order (lower pair only after every higher candidate conclusive-none); used by cache path :628 and expanding-window stop :1434. Test acceptance.rs:1091 (3 seam families >4 KiB, fresh + cache-warmed + repeat, expected ranges derived from fixture construction) is discriminating. W11 shape probe caret14 -> (14,3027); fuzz seam cases 0 fails. The fix introduced no correctness bug (its timing residual is F1, on the pre-existing ancestry walk). |
| W11 LOW-1 tiny-budget slicing cumulative | VERIFIED | Canonical blocks document.rs:350, gate memo `GateCache`:478/`block_query_bounded_cached`:986, block-token compute :1009 + collect :361 under the 1 MiB cap :496. Test acceptance.rs:1172 (separate cold instance, call/time bounds, progress + concat equality) discriminating. Probe deep-closed 2000: 50 µs -> 5 calls/9.7 ms, 1 ms -> 5/9.8 ms, 10 ms -> 2/10.3 ms, concat_ok; fuzz slice 12,781 cases/0 fails incl. cross-start 0. |
| W11 LOW-2 bracket-cache byte bound | VERIFIED | `retained_bytes` counts vec capacity document.rs:459, gated at :1395. Tests document.rs:1740 (capacity unit) and :1770 (70,000 unmatched `(` not retained) both fail under len-counting — discriminating. No new bug. |
| W11 LOW-2 (desync) same-length reparse | DEFERRED — reason holds | Length check document.rs:920 (pending kept on mismatch); `InputEdit` carries bytes/points only (no text/hash), so same-length desync is undetectable in-core and remains the S1 adapter contract. Fuzz: 1,930 desync-recovery checks pass (Err, pending kept, fresh-equal after correct reparse). |
| W12 opt#2 engine cache index | DEFERRED — reason holds | Lookup still linear `rposition` engine.rs:235 over the per-doc deque only; saving still unmeasured, deque-index invalidation risk stands. |
| W12 opt#3 register_pack budget | DEFERRED (owner) — holds | Bench median 23.31 ms vs ≤5 ms budget MISS unchanged; needs lazy/aspect registration or a budget amendment, not micro-work. |

## Findings by severity

- F1 MEDIUM — `brackets_at` string/comment ancestry walk is quadratic in tree depth and runs before (bypassing) the bracket cache on every call. `inside_string_or_comment` (document.rs:411-424) walks `node.parent()` from the smallest named node, called per candidate at :1356-1360. Measured (release, repeated calls): pure-JSON nesting caret at depth 875 -> ~31 ms/call (scaling: depth 33:0.07 ms, 166:1.6 ms, 333:4.8 ms, 666:19 ms, 1333:74 ms); Rust 2,000 nested `fn` caret at depth ~1000 -> ~200 ms with two candidates, ~100 ms with one (caret 7007 vs 7006), ~800-920 ms at the deepest caret (13999); by contrast whole-tree `sexp()` on the same tree takes 4.6 ms and a 1 KB-window highlight 2.3 ms. Fuzz: 80/1,705 bracket cases median >25 ms (max 516.8 ms), all results correct — the cache cannot help because ancestry precedes it. W10 tests missed this shape (caret at depth-1 first `{`; 40k unclosed parens are flat ERROR, shallow ancestry + scanner fallback). Fix: replace the parent-walk with a descend-from-root path check (`goto_first_child_for_byte`, collecting kinds en route — pattern already in `byte_looks_pathological` document.rs:290); est. <1 ms (estimate, unprototyped: root is not exposed externally). Add deep-caret acceptance tests (pure JSON n=2500 caret 875; Rust blocks n=2000 mid-caret; ≤25 ms release), keeping existing string/comment ancestry cases.
- F2 MEDIUM — incremental sexp != fresh sexp when a pending edit introduces the error. The seed guard (document.rs:933-934) skips seeding only when the pre-parse edited tree already `has_error`; an inserted `/*` leaves that tree error-free (Tree::edit adds no nodes), so the seeded parse's ERROR recovery diverges from fresh. Reproducer: 321-byte text of three bench-template functions (`rust_source` template, crates/scode-syntax/benches/syntax_bench.rs:31), single `input_edit(text, 93..93, "/*")` + `edited` + `reparse` -> sexp differs (40-function analogue diff: incremental groups a stray identifier+string under a `let_declaration`, fresh leaves them bare); tokens/folds equal, brackets exhaustive-equal on the 40-function case. Rates: Rust random multi-edit search 214/20,000 sexp diffs (1.07%) with tok_diff=0 and folds_diff=0; JSON 0/10,000; main fuzz edited phase 2/2,381 cases. Shipped query outputs were unaffected in every measured case, but the documented invariant (crates/scode-syntax/src/lib.rs:26-31; PRD 050 acceptance #1) is false as stated and the acceptance `assert_matches_fresh` oracle is fragile for error-introducing edit alphabets. Fix: when a seeded parse lands on an error root, redo it as a fresh parse (cost only on error results; measure error-state typing p95 before adopting), or amend the invariant to tokens/folds/brackets equality. Regression test: the reproducer above asserting sexp equality.
- F3 LOW — folds/brackets queried while edits are pending return mixed stale+edited results; highlight has an explicit pending guard (document.rs:1082) but `folds_in`/`brackets_at` do not. Probes: after recording an inserted line, folds pending=[(0,53)] vs fresh_old [(0,27),(28,55)] vs fresh_new [(0,44),(45,72)]; brackets pending pair (0,4) vs fresh_old (1,3) vs fresh_new (1,5) for `((1)) ((2))` + insert `(` at 2. Pre-existing and transient (until reparse); no in-repo caller queries while pending. Fix: mirror highlight's guard in `folds_in` (empty) and `brackets_at` (None), and document reparse-first on all three.

## Fresh-eyes on the W12 new code (other axes)

No new panics on public input found: new code uses checked/saturating arithmetic and `get()`; bogus-points edits (valid bytes, absurd row/column) did not panic and reparsed fresh-equal in probes; fuzz catch_unwind recorded 0 crashes. No races observed: suites 5× `--test-threads=32` clean; the new `RefCell` gate cache borrows are scoped (cache read released before `compute_block_tokens` at document.rs:1176, write borrow after) with no re-entrant path. No leaks: gate/bracket caches cleared on `edited`/`reparse` (:900-901, :968-969) and revision-checked; block-token bytes counted by capacity under the 1 MiB cap (:496, insert gate :1195; HashMap overhead uncounted, trivial); no threads, file handles, temp files, or LMDB envs in src (TOCTOU surface nil). Error paths: desync keeps pending edits (fuzz-verified), parse failure restores the old tree (:943-946). API: the W12 wave changed no public signatures (dad0bdc touched only document.rs internals + acceptance tests); no TLA+ changes (TLC 5/5 green above). One wording residual: first-touch `compute_block_tokens` (document.rs:1176) runs to block completion before the collect deadline check — measured ≤4.1 ms at ≤1 ms budgets on deep mid-range docs (probe under load 4-9), so the ≤25 ms/call criterion holds, but "checked on every collected token" describes only the collect phase.

## Fuzz (scratch crate under $HOME/cache/w11-syntax/fuzz, release, seed 0x9E3779B97F4A7C15 family; 317.9 s wall incl. probes, 300 s in timed phases; deleted after)

h2_budget 10,441 cases/20,882 calls: 0 progress/correctness fails and 0 fails at budgets ≤1 ms after classification — raw threshold crossings 35 are 21 whole-doc calls at 5 s budget (26-99 ms of legitimate work), 12 at 25 ms budget (26.0-30.6 ms around the deadline), and 2 small-budget spikes (33.4/33.6 ms) not reproduced in an isolated fresh-doc probe (180 first calls at 50 µs/1 ms across two runs, max 4.01 ms, under VM load 4-9 from parallel worktrees). slice_concat 12,781 cases/18,612 calls/0 fails (sliced == generous-sliced, cross-start == full-clipped also 0; max call 21.6 ms at large budget). folds_deep 6,523 cases/19,569 calls/0 fails, max 5.24 ms. brackets 1,705 cases/8,959 calls: correctness 0 everywhere (seam families, fresh/warmed/repeat consistency, exhaustive-offset forward-vs-reverse — every W11-failing category is 0), timing 80 median->25 ms cases = F1. edited_reparse 2,381 round cases/11,376 checks: sexp fails 2 = F2 (supplemented by the targeted 20,000-trial Rust / 10,000-trial JSON searches above), desync recovery 1,930 checks pass, bogus byte-edits dropped, multi-call `edited()` sequencing otherwise fresh-equal. Categories that failed in W9/W11 (highlight budget, folds/brackets boundedness-by-traversal, bracket priority) are 0 except the new F1 timing class.

## Benches (Divan, release; W13 two runs under load 4-9 from parallel worktrees vs W12 after-median)

| Bench | W12 after | W13 run1/run2 median | Δ (run2) | Budget |
|---|---|---|---|---|
| initial_highlight_1k_lines | 2.593 ms | 3.094 / 2.916 ms | +12% | ≤30 ms PASS |
| incremental_reparse_1char_1k | 264.8 µs | 268.9 / 296.0 µs | +12% | p95 probe PASS |
| fold_query_1k | 633.5 µs | 687.7 / 683.1 µs | +8% | ≤1 ms PASS |
| fold_query_1k_viewport | 120.1 µs | 192.9 / 117.9 µs | −2% | — |
| register_pack | 22.74 ms | 24.41 / 23.31 ms | +3% | ≤5 ms MISS (owner) |
| highlight_slice_budget_respected | 479.9 µs | 467.7 / 459.4 µs | −4% | 1 ms slice PASS |
| edited_record_only_100 | 102.8 µs | 109.0 / 112.9 µs | +10% | — |
| brackets_at_1k | 690.5 ns | 760.5 / 489.7 ns | −29% (W12 filtered rerun 479.7 ns) | cache-hit path |
| input_edit_at_end_1k | 22.06 µs | 23.33 / 22.52 µs | +2% | — |

No sustained regression >20%: both crates are byte-identical to dad0bdc, so run-to-run median swings (e.g. viewport +61% in run1, −2% in run2) are load noise by construction; fastest times are stable (e.g. initial_highlight fastest 2.571 ms in run2).

## Ranked remaining optimizations

1. F1 ancestry down-walk (measured 200-900 ms deep-caret cases -> est. <1 ms; estimate unprototyped, correctness must keep string/comment cases).
2. F2 fresh-parse-on-seeded-error (est. cost = fresh parse only when the seeded result has an error; initial-highlight bench 2.6-2.9 ms total for 1k lines bounds the parse share — measure error-state reparse p95 first).
3. F3 pending-state guards for folds/brackets (trivial, mirrors highlight).
4. Block-token cache LRU eviction instead of stop-retaining at the cumulative 1 MiB cap (document.rs:1195) — a >300 KB deep-and-token-dense doc sliced at tiny budgets may recompute later blocks per slice (estimate; measured 160 KB deep doc slicing is fine: 40 calls/44 ms at 1 ms).
5. Engine cache index key->slot (engine.rs:235) — saving still unmeasured; deferral stands.
6. `register_pack` ≈23 ms vs 5 ms budget — owner lazy/aspect-registration or budget decision (target-hardware bench still owed).

## Owner notes

- W12's proposed PRD 050 amendments (budget/empty-batch wording, block-drop determinism, register budget, same-length desync contract, folds_in partiality) are still unapplied; add F2's invariant decision (fix vs relax wording in lib.rs/PRD 050) to the same docs pass. This review edited no docs/code.
- The brief named worktree `scode-wt-w11-syntax`, which no longer exists; this run used `scode-wt-w13-syntax`@ac3d103 on branch `opt/w13-syntax` as provided by the harness. Syntax crates are byte-identical there to dad0bdc (`git diff dad0bdc..HEAD` empty for both crates).
- Timing caveat: VM load averaged 4-9 (parallel W13 worktrees) during fuzz/benches; all spike classifications above rest on median/repeat probes, and F1's effect sizes (30-900 ms, quadratic scaling, halving with one candidate) are far above that noise floor.
- No subagents were started; scratch under $HOME/cache/w11-syntax was deleted after the run.