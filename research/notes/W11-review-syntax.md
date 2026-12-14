# W11-review-syntax — re-check of scode-syntax + scode-languages after the W10 fix wave

| | |
|---|---|
| Status | Done — **CHANGES NEEDED** (0 critical / 0 high / 1 medium / 2 low) |
| Owner | W11-review-syntax agent |
| Last updated | 2026-12-14 |
| Depends on | `research/notes/W9-review-syntax.md`, `research/notes/W10-fix-syntax.md`, `research/notes/W3-review.md`, `docs/prd/050-syntax-intel.md`, ADR-0007, ADR-0011 |

Verdict: **CHANGES NEEDED**. All W10 boundedness fixes verify (highlight/folds/brackets on deep/ERROR trees are now ≤25 ms in fuzz), and no W9-failing fuzz category recurs, but the new expanding-window bracket collection introduced a pair-selection regression at bracket seams (MEDIUM-1 below).
Method (TMPDIR=$HOME/cache/tmp, CARGO_TARGET_DIR=$HOME/cache/w11-syntax-target): read all src of both crates + acceptance tests + benches + PRD 050/ADR-0007/0011; `cargo test -p scode-syntax -p scode-languages` 48 passed/1 ignored (3+30+15), clippy `-D warnings` clean, release `--ignored` p95 probe median 164.9 µs/p95 1.184 ms/max 10.6 ms (500 samples, ≤8 ms PASS), suites 5× `--test-threads=32` all clean; `cargo test --workspace --no-fail-fast` 514 passed/0 failed/3 ignored; TLC 5/5 specs green (`specs/tla/run.sh`); src of both crates byte-identical to the W10 fix commit (`git diff 1ed1248..HEAD` empty for both crates); grep: `#![forbid(unsafe_code)]` both crates, no threads/locks/`std::fs`/`Command` in src, no non-test `unwrap`/`expect`/`panic!` (only `unwrap_or*`).

## Fix verification: W9 findings -> W10 fixes in merged code

| Finding | Verdict | Evidence (regression test meaningful?) |
|---|---|---|
| HIGH-1 highlight budget on deep/ERROR trees | VERIFIED | Caps: overlapping 8192 `document.rs:184`, ERROR breadth 2048 `:209`, count `:241`, sampled gate `:289,332`, applied at `:953`. Tests `w10_high1_*` (acceptance.rs:909,946,971) assert ≤25 ms release + progress — discriminating. Fuzz h2_budget (below) 0 fails incl. padded/flanked shapes. |
| MEDIUM-1 unbounded folds/brackets traversals | REGRESSED (boundedness VERIFIED, pair choice regressed) | Folds segmented gate `document.rs:193,1020,1045`; brackets expanding window `:1172`, windowed cache `:496`, scanner fallback `:1188`. Tests (acceptance.rs:998,1018,1043,1062) are meaningful for their shapes but use spaced `fn f() {` (acceptance.rs:1062), missing the seam — see MEDIUM-1. Fuzz: folds 0 fails; brackets timing bounded (max 8.22 ms) but priority inversions found. |
| LOW-1 flaky slicing assertion | VERIFIED | Non-empty assertion dropped, progress+concat kept (acceptance.rs:447-456). 5× `--test-threads=32` runs clean here. |
| LOW-2 same-length reparse desync | DEFERRED — reason holds | Length check `document.rs:802-804`, contract documented `:794-799`; `InputEdit` (re-exported `lib.rs:54`) carries bytes/points only, no inserted text/hash, so same-length desync is undetectable in-core. Fix remains the S1 adapter contract. Fuzz desync-length probes 0 fails. |
| Owner note: `document_mut` idle sweep | VERIFIED | Prune sparing requested id `engine.rs:194-198`. Test `w10_document_mut_*` (engine.rs:510) backdates an idle doc and asserts the sweep — discriminating. |
| Opt #2 bracket cache byte bound | VERIFIED (code) / WEAK (test) | Cap 1 MiB `document.rs:199`, retained-bytes `:414`, gate `:1160`. Test `w10_brackets_cache_*` (`document.rs:1468`) only exercises a caret at 0 whose pair is in the first 4 KiB window (retained ≪ cap via the window, not the cap) — removing the cap alone would still pass it. See LOW-2. |
| Opt #3 engine cache index | DEFERRED — reason holds | Lookup still linear `rposition` `engine.rs:233-235`; saving remains unmeasured and deque-index invalidation is the stated risk. No correctness issue. |

## Findings by severity

- MEDIUM-1 (W10 regression) — Expanding-window bracket collection breaks candidate priority at bracket seams. `brackets_at` documents "the byte at offset, else the byte before it" (`document.rs:1078-1098`), and pre-W10 whole-doc `find_bracket_pair` (`:472-486`) honoured that order. The new loop returns as soon as *any* candidate has a pair in the window (`document.rs:1193`), and the cache path returns any cached pair as conclusive (`:501-503`) without checking higher-priority candidates. Reproducer (measured): Rust `fn f(){}fn g(){` + `" let x = 1;\n"`×251 + `}`, caret at byte 14 (`{`): returns the `()` pair `(12,13)` instead of the brace pair `(14,3027)`; threshold is the primary match lying beyond the initial window (primary+2049) — probe table: distances ≤2000 B OK, ≥2040 B all priority-fail (7/10). Systematic seams in fuzz fail the same way fresh and cache-warmed; 24,638 priority-classified inversions in random-soup fuzz (some may be pre-existing query-miss artefacts — the valid-Rust seam construction isolates the window mechanism). Impact: caret between `)` and `{`/`(`/`[` of a block whose match is >2 KiB away highlights the wrong pair. Scanner-fallback and JSON paths unaffected. Fix: only early-return a lower-priority candidate's pair when every higher-priority candidate is conclusive-none in-window (reuse the direction checks in `cached_brackets_result`); apply the same guard before `:501`. Add acceptance seam tests (distance >4096 B, fresh + warmed cache, seam families).
- LOW-1 — Tiny-budget slicing over deep-closed trees is cumulatively very slow: per highlight call the sampled gate descents + full overlapping-node count (`document.rs:332,241`) and segment cursor restart repeat while the deadline stops at the first capture past slice start. Measured (release): Rust `"fn f(){"`×2000 closed (16 KB, depth 2000) at 1 ms budget = 8,859 calls / 17.3 s (≈1.9 ms/call, advancing ~2 B/call); at 50 µs = 11,952 calls / 18.1 s; at 10 ms = 2 calls / 14.8 ms. Per-call ≤25 ms criterion still holds (h2 fuzz max 13.61 ms) and realistic NSH budgets (≈25 ms) are unaffected, hence LOW. Fix: memoize gate decisions per (revision, segment) or make the count deadline-aware while keeping the decision budget-independent; add a deep-closed tiny-budget slicing probe with a cumulative bound.
- LOW-2 — Bracket-cache-bound regression test does not exercise the cap (see table). Fix: add a white-box shape forcing whole-doc collection over 1 MiB of tokens (e.g. 70,000 unmatched `(` in Rust → scanner fallback, retained 70,000×16 B > cap → not retained) asserting the cache stays ≤1 MiB.

## Fuzz (scratch crate under $HOME/cache/w11-syntax/fuzz, release, seed 20261214, 322 s harness / 5m26s wall; deleted after)

h2_budget 1596 cases/0 fails, max 13.61 ms at 1 ms budget (unclosed/pure/closed JSON, Rust parens/blocks, pads 0-12k, flanked deep nests, random shapes — all ≤25 ms). slice_concat: main loop 16 cases/0 fails in its 55 s window (tiny-budget deep-closed cases consumed the window — LOW-1) + supplementary 60 cases/0 fails (budgets 50 µs-200 ms × starts 0/17/4097 on gated deep docs; sliced == generous-sliced). folds_deep 1134/0, max 2.76 ms. brackets 23,876,374 offset cases: 24,638 priority-classified inversions (MEDIUM-1; clean in valid-Rust seams), max call 8.22 ms; remaining oracle diffs are invalid-soup query/scanner/ancestry divergences (JSON code-like-oracle probe 29/15,547) — pre-existing semantics, not W10 regressions. edited_reparse 105,811 steps/0 (multi-call edited→reparse fresh-equal sexp+tokens, ERROR transitions, length-desync rejected with pending kept, bogus-edit panic hunt 0 panics). random_seq 100,298 steps/0 (sexp/tokens vs fresh after every reparse; brackets vs fresh incl. cache order). Every category that failed in W9 is now 0 except the new bracket-seam class. Fresh-eyes axes: no races/leaks/TOCTOU surface (synchronous design, no threads/handles/temp files in src; `RefCell` bracket cache is `!Sync` by construction); W10 touched no TLA specs and no public signatures (docs updated at `document.rs:871-883,1018-1019,1090-1098`, `token.rs:209-214`, `engine.rs:185-198`).

## Benches (Divan, release; W11 median vs W10 after-median)

| Bench | W10 after | W11 median | Δ | Budget |
|---|---|---|---|---|
| initial_highlight_1k_lines | 2.771 ms | 2.691 ms | −3% | ≤30 ms PASS |
| incremental_reparse_1char_1k | 300.1 µs | 351.9 µs (fastest 194.3 µs) | +17% (noise band) | p95 probe 1.184 ms ≤8 ms PASS |
| fold_query_1k | 945.4 µs | 952.4 µs | +1% | ≤1 ms PASS |
| fold_query_1k_viewport | 159.5 µs | 118.2 µs | −26% | — |
| register_pack | 23.85 ms | 24.02 ms (fastest 20.67) | +1% | ≤5 ms MISS (known, owner decision) |
| highlight_slice_budget_respected | 905.4 µs | 905.4 µs | 0% | 1 ms slice PASS |
| edited_record_only_100 | 107.3 µs | 110.4 µs | +3% | — |
| brackets_at_1k | 660.7 ns | 480.7 ns (fastest 459.7 ns) | −27% median, fastest +2% | cache-hit path |
| input_edit_at_end_1k | 30.2 µs | 30.22 µs | 0% | — |

No regression >20% attributable to code (the only >20% moves are improvements or median noise with fastest unchanged).

## Ranked remaining optimizations

1. Gate-decision memoization for highlight segments (LOW-1; measured 17.3 s cumulative tiny-budget case above — prototype not attempted, read-only scope).
2. Engine cache index key→slot (`engine.rs:235` linear `rposition`; W9 probe showed ~35k entries at cap) — saving still unmeasured, deferral stands (est. only).
3. `register_pack` rust ≈24 ms vs 5 ms budget (MISS unchanged) — needs the owner lazy/aspect-registration or budget decision, not micro-work.
4. Bracket cache retained-bytes uses `len` not capacity (`document.rs:414`, documented "approximate") — ≤~2× slack vs the 1 MiB cap; switch to capacity for an exact bound (est.).

## Owner notes

- PRD 050 §4/§8/§10.2 amendments proposed in W10 (empty incomplete batches allowed; node-cap token dropping; register budget on target hardware; LOW-2 S1 contract) are still unapplied — decide and amend docs (this review edited no docs/code).
- `folds_in` subset-of-`folds()` can diverge beyond the first gated segment on pathological docs (documented `document.rs:1018-1019`); normal docs verified subset-equal in fuzz.
- Gate decisions are per aligned segment (segments anchor at the caller's range start); sliced==full was verified for same-start slicing in fuzz — cross-start alignment near the 8192/2048 thresholds is untested residual (no reproducer found; est. LOW).