# W10-fix-syntax — close the W9 review findings for syntax

| | |
|---|---|
| Status | Done — 4 closed / 1 deferred (see table) |
| Owner | W10-fix-syntax agent |
| Last updated | 2026-12-14 |
| Depends on | `research/notes/W9-review-syntax.md`, `research/briefs/W10-fix-syntax.md`, `docs/prd/050-syntax-intel.md` |

Scope edited: `crates/scode-syntax/**`, `crates/scode-languages/**` only (+ this report). Env: `TMPDIR=$HOME/cache/tmp`, `CARGO_TARGET_DIR=$HOME/cache/w10-syntax-target`. All new tests were added first and run against pre-fix code (release); failing assertions below are verbatim from that red run.

## Findings

| # | severity | status | fix (file:line) | regression test + pre-fix failing assertion |
|---|---|---|---|---|
| HIGH-1 | HIGH | CLOSED | Segment node cap: overlapping-node cap 8192 (`document.rs:184`), ERROR-breadth cap 2048 (`:209`), seek-stack count (`:241`), sampled gate (`:332`), applied in `highlight` (`:888`); capped segments dropped deterministically | `w10_high1_highlight_bounded_deep_unclosed_json` (acceptance.rs:909): `1ms budget took 270.032797ms on unclosed deep JSON array`; pure `[`: 310.9 ms; Rust parens: 74.4 ms — all now pass ≤25 ms release |
| MEDIUM-1 | MEDIUM | CLOSED | Folds: segmented scan stopping at sampled depth>512/ERROR-breadth segments (`document.rs:193,289,1020`). Brackets: expanding-window query collection (`:1172`), scanner fallback over-cap, windowed cache with conclusive-miss logic (`:496,1098`), cache retained-byte cap 1 MiB (`:199`) | `w10_medium1_folds_bounded_on_deep_rust`: `folds() took 1.01784529s`; `folds_in`: 293.9 ms; brackets parens: 42.6 ms; nested blocks: 90.7 ms — all now pass |
| LOW-1 | LOW | CLOSED | Dropped the non-empty-incomplete-batch assertion, kept progress + concatenation (acceptance.rs:424) | Pre-fix flake (W9 repro): `incomplete batch must carry at least one token` at old acceptance.rs:448 under `--test-threads=32`; not deterministically red on this machine — the corrected test passes debug+release here |
| LOW-2 | LOW | DEFERRED | No core change (already documented at `reparse`, document.rs) | Reason: `InputEdit` carries no inserted text/hash, so same-length desync is undetectable in-core; fix is the S1 adapter contract — amendment text under "For the owner" |
| Owner note: `document_mut` sweep | LOW (note) | CLOSED | `document_mut` now prunes idle docs sparing the requested id (engine.rs:194) | `w10_document_mut_prunes_idle_docs_opportunistically` (engine.rs:510): pre-fix `document_mut must prune idle-aged docs` |
| Opt #2 cache bound | (part of MEDIUM-1) | CLOSED | Bracket cache retained bytes ≤1 MiB, else not retained (document.rs:199) | `w10_brackets_cache_retained_bytes_bounded` (document.rs:1468): pre-fix `brackets cache retained 1440000 bytes exceeds 1MiB bound` |

Guard added: `folds_spanning_multiple_segments_returned` (acceptance.rs:1087) proves a >4 KiB fold node is still returned whole by the segmented folds scan (passed pre- and post-fix).

## Optimizations (W9 ranked 1–3)

| # | item | status | evidence |
|---|---|---|---|
| 1 | Node-visit caps (highlight/folds/brackets) | DONE | Pathological probes: JSON unclosed segment 295 ms → ~5 µs (probe, release); W10 tests ≤25 ms (pre-fix 42 ms–1.02 s) |
| 2 | Expanding-window brackets + bounded cache | DONE | Nested-block pair still found (first `{` → last `}`); cache-hit bench unchanged (fastest 449.7→450.7 ns) |
| 3 | Engine cache index (key→slot) | DEFERRED | Saving unmeasured; deque-index invalidation on evict/LRU-move is churn/risk. Brief condition is measured/reproduced gain — not met |

## Benches (Divan, release, median before → after; slowest/fastest in scratch logs)

| Bench | before | after | Δ | budget |
|---|---|---|---|---|
| initial_highlight_1k_lines | 3.237 ms | 2.771 ms | −14% | ≤30 ms PASS |
| incremental_reparse_1char_1k | 311.1 µs | 300.1 µs | −4% | p95 probe 5.07 ms ≤8 ms PASS |
| fold_query_1k | 712.5 µs | 945.4 µs | +33% FLAG (fastest 597.7→619.7 µs, +4%; filtered rerun median 719 µs) | ≤1 ms PASS (median) |
| fold_query_1k_viewport | 189.3 µs | 159.5 µs | −16% | — |
| register_pack | 27.58 ms | 23.85 ms | −14% (unchanged path, noise) | ≤5 ms MISS (known, owner decision) |
| highlight_slice_budget_respected | 905.8 µs | 905.4 µs | 0% | 1 ms slice PASS |
| edited_record_only_100 | 103.2 µs | 107.3 µs | +4% | — |
| brackets_at_1k | 479.7 ns | 660.7 ns | +38% FLAG median (fastest 449.7→450.7 ns, +0%; cache-hit path unchanged) | — |
| input_edit_at_end_1k | 29.8 µs | 30.2 µs | +1% | — |

Flags >20% are median-only with fastest unchanged and high run variance on this VM (W9 saw the same pattern); no attributable code regression on those paths. Fold segmented overhead was measured and reduced (full count → sampled gate): 719 µs median on the filtered rerun.

## Fuzz re-run (scratch crate under `$HOME/cache/w10-syntax/fuzz`, release, seed 20261214)

First full run found a residual the acceptance tests missed: h2_budget 119/3031 fails, all JSON unclosed arrays N≈7.4k at 43–50 ms (ERROR breadth 7.4k < the then-8192 threshold). Fixed via the 2048 ERROR-breadth cap above, then re-ran on final code: **h2_budget 3132 iters / 0 fails (180 s)**, slice_concat 103591/0 (45 s), random_seq 15449/0 (45 s), brackets_folds 161474/0 (45 s).

## Verify (final code)

- `cargo fmt -p scode-syntax -p scode-languages -- --check` clean; `cargo clippy -p scode-syntax -p scode-languages --all-targets -- -D warnings` clean; `RUSTDOCFLAGS="-D warnings" cargo doc` clean.
- `cargo test -p scode-syntax -p scode-languages`: 3 + 30 + 15 passed, 1 ignored (p95 probe; release `--ignored`: median 257.7 µs, p95 5.07 ms, max 32.0 ms).
- `cargo test --workspace --no-fail-fast`: 451 passed / 0 failed / 3 ignored (W9 baseline 440; +11 = 8 acceptance + 3 unit).
- Dependency direction unchanged (`cargo tree -e normal`): scode-languages → scode-syntax → scode-proto + tree-sitter{,-highlight,-language}; no nsh/scode-doc edges.

## For the owner (proposed texts; docs/ not edited)

1. PRD 050 §4 Budget, §8 row 3, §10.2 — replace "with at least one line of tokens" / "≥1 line" with: "returns within the supplied budget and always advances `next_from`; incomplete batches may be empty mid-line (no ≥1-line guarantee). Segments over the overlapping-node visit cap (8192; ERROR-node breadth cap 2048) drop their tokens deterministically on every path; folds stop at the first such segment and brackets fall back to the scanner."
2. PRD 050 §8 Pack startup — replace "≤ 5 ms per pack" with: "≤ 5 ms per pack on target hardware; usr1 VM measures rust ≈24–28 ms — bench on target hardware or adopt lazy/aspect registration before gating this budget."
3. PRD 050 §5/§9 (LOW-2) — add failure row: "Text/edit desync: length is checked in-core (`E_PARSE`, pending edits kept); a same-length mismatch is prevented by the S1 adapter contract — `reparse` must be called with the exact text the recorded edits were applied to (checklist item). A future expected-text hash in the edit record would make this checkable in-core."

## Disagreements / deviations from the review sketches (with measurements)

- HIGH-1 sketch (overlapping count alone) is insufficient for the actual tree shapes: unclosed JSON/Rust parse as flat ERROR roots — segment 0..4096 of `[`×20000+`1` has only 4097 overlapping nodes (≤8192) yet a query step takes ~300 ms at any segment size/position, scaling with ERROR child count. Hence the separate ERROR-breadth cap (2048; fuzz found 8192 still allowed 43–50 ms at N≈7.4k).
- A full count on every segment regressed tiny-budget slicing (progress collapses: deadline expires during counting — measured >500 calls, no termination) and fold_query_1k (+60% median, over budget). Hence the sampled descent gate for highlight/folds (full count only when triggered / for brackets). `named_descendant_for_byte_range` descents measured quadratic on deep trees (943 ms) and are not used in gates; TreeCursor `goto_first_child_for_byte` descents are used instead.
- MEDIUM folds sketch (cap inside the matches loop) cannot bound the first uninterruptable `matches.next()` step; gates run before the query instead. Folds stop at the first gated segment (partial hints), so `folds_in` subset-of-`folds()` can diverge on pathological docs beyond the stop point — documented in code; normal docs unaffected (fuzz brackets_folds 0 fails).
- Opt #3 deferred (above); LOW-2 deferred per the review's own "no core change required" verdict.
