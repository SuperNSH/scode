# W12-fix-syntax — close the W11 review findings for syntax

| | |
|---|---|
| Status | Done — 3 closed / 0 partial / 0 deferred (findings); ranked opts #2/#3 deferred to owner below |
| Owner | W12-fix-syntax agent |
| Last updated | 2026-12-14 |
| Depends on | `research/notes/W11-review-syntax.md`, `research/briefs/W12-fix-syntax.md`, `docs/prd/050-syntax-intel.md`, ADR-0007/0011 |

Scope edited: `crates/scode-syntax/**`, `crates/scode-languages/**` only (+ this report). Env: `TMPDIR=$HOME/cache/tmp`, `CARGO_TARGET_DIR=$HOME/cache/w12-syntax-target`. Proof: tests added first and run on pre-fix code (release); acceptance tests re-proven by `git stash push crates/scode-syntax/src/document.rs` (tests kept), run, `git stash pop`. Assertions verbatim.

## Findings (W11: 0 critical / 0 high / 1 medium / 2 low)

| # | severity | status | fix (file:line) | regression test + pre-fix failing assertion |
|---|---|---|---|---|
| MEDIUM-1 | MEDIUM | CLOSED | `prioritized_bracket_result` (`document.rs:591`): decide candidates in priority order; lower pair only after every higher candidate is conclusive-none. Used by the cache path (`:628`) and the expanding-window stop (`:1434`). No API change | `w12_medium1_bracket_seam_priority_rust` (acceptance.rs:1091; brace/paren/bracket seams, fresh + cache-warmed + repeat): `left: (ByteRange { start: 12, end: 13 }, ...) right: (ByteRange { start: 14, end: 15 }, ByteRange { start: 4815, ... })` — "brace-after-paren: seam priority violated (fresh); primary byte at 14 must win over the byte before it" |
| LOW-1 | LOW | CLOSED | Canonical-block highlight: segments are 4 KiB blocks clipped to the range (`document.rs:1136`); gate memoised per (revision, block) (`:986`, `GateCache:478`) and block mapped-tokens cached per revision under a 1 MiB cap (`:496`, compute `:1009`, collect `:361`); count walk drops its per-node temp vec (`:242`). Decisions budget- and slice-start-independent | `w12_low1_tiny_budget_slicing_deep_closed_progresses` (acceptance.rs:1172; slicing a cold doc, reference from a separate instance): pre-fix `tiny-budget slicing of deep-closed doc exceeded 500 calls (from=4081)`; post-fix 5 calls / 9.6 ms at 1 ms (fuzz probe) |
| LOW-2 | LOW | CLOSED | `CachedBrackets::retained_bytes` counts vec capacity, not length (`document.rs:459`); the existing retention gate then bounds the retained allocation exactly (W11 opt #4) | `w12_low2_brackets_cache_retained_bytes_counts_capacity` (document.rs:1740): `left: 12000 right: 1200000` ("must count capacity, not len"); `w12_low2_bracket_cache_cap_unmatched_parens_not_retained` (`:1770`, 70,000 unmatched `(` in Rust): `brackets cache retained allocation 1572864 bytes exceeds 1MiB bound` |

## Ranked optimizations (W11)

| # | item | status | evidence |
|---|---|---|---|
| 1 | Gate-decision memoisation (LOW-1) | DONE, extended | Gate memoisation alone still advanced ~17 B/call: the query-cursor restart re-enumerates enclosing captures per slice (probe: generous highlight from byte 8192 = 5.19 ms whole-remainder, vs ~17 B/call sliced). Hence canonical segments + block-token cache above. Deep-closed 1 ms slicing: W11 8,859 calls / 17.3 s → 5 calls / 9.6 ms |
| 2 | Engine cache index key→slot (`engine.rs` linear `rposition`) | DEFERRED | Saving still unmeasured (reviewer's own verdict); deque-index invalidation risk stands. No measured gain to claim under the brief's condition |
| 3 | `register_pack` ≈24 ms vs 5 ms budget | DEFERRED (owner) | Unchanged (22.7 ms median below); needs lazy/aspect registration or budget decision, not micro-work — amendment text below |
| 4 | Bracket cache retained bytes: len → capacity | DONE | LOW-2 row above; 70k-shape retained allocation 1,572,864 B pre-fix → not retained post-fix |

## Benches (Divan, release, median before → after)

| Bench | before | after | Δ | budget |
|---|---|---|---|---|
| initial_highlight_1k_lines | 3.065 ms | 2.593 ms | −15% | ≤30 ms PASS |
| incremental_reparse_1char_1k | 254.7 µs | 264.8 µs | +4% (fastest 185.5→190.2 µs) | p95 probe 1.24 ms ≤8 ms PASS |
| fold_query_1k | 695.1 µs | 633.5 µs | −9% | ≤1 ms PASS |
| fold_query_1k_viewport | 121.3 µs | 120.1 µs | −1% | — |
| register_pack | 22.79 ms | 22.74 ms | 0% | ≤5 ms MISS (owner, unchanged) |
| highlight_slice_budget_respected | 905.4 µs | 479.9 µs | −47% FLAG (improvement; bench reuses one doc so block-token cache is warm after first touch; slowest 1.125 ms) | 1 ms slice PASS |
| edited_record_only_100 | 106.7 µs | 102.8 µs | −4% | — |
| brackets_at_1k | 470.7 ns | 690.5 ns | +47% FLAG median-only; filtered rerun median 479.7 ns (fastest 449.7→459.7 ns) — noise, path unchanged | cache-hit path |
| input_edit_at_end_1k | 30.34 µs | 22.06 µs | −27% FLAG (untouched path — indicates the run-to-run noise band on this VM) | — |

## Fuzz re-run (scratch crate under `$HOME/cache/w12-syntax/fuzz`, release, seed 20261214; deleted after)

- brackets (≥3 min phase that failed in W11): **1,149,621 cases / 0 failures in 180 s** (14,248 docs; valid-seam families fresh/warmed/repeat + random-soup fresh-vs-warmed-vs-repeat consistency vs a second instance). Max single `brackets_at` 28.984 ms (one spike among 1.15M calls; no failures).
- slice_concat: **425 cases / 0 failures in 90 s** (budgets 50 µs–200 ms × starts 0/17/4097/8192 on deep-closed/unclosed/pure/parens/normal shapes; sliced == generous-sliced). Cold deep-closed probe: 50 µs → 5 calls/11.4 ms, 1 ms → 5/9.6 ms, 10 ms → 2/10.9 ms, concat_ok all.
- h2_budget: **327 cases / 0 failures in 30 s**, max call 3.343 ms at 1 ms budget (≤25 ms criterion).

## Verify (final code)

- `cargo fmt -p scode-syntax -p scode-languages -- --check` clean; `cargo clippy ... --all-targets -- -D warnings` clean; `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps` clean; `#![forbid(unsafe_code)]` + `#![deny(missing_docs)]` intact in both crates.
- `cargo test -p scode-syntax -p scode-languages` (debug): 3 + 32 + 17 passed, 1 ignored; release `--ignored` p95 probe (500 samples): median 187 µs, p95 1.236 ms, max 14.4 ms — ≤8 ms PASS. `cargo bench -p scode-languages`: no bench targets (0).
- `cargo test --workspace --no-fail-fast`: **518 passed / 0 failed / 3 ignored** (W11 baseline 514; +4 = the new tests).
- Dependency direction unchanged (`cargo tree -e normal` grep): `scode-languages → scode-syntax → scode-proto` (+ tree-sitter{,-highlight,-language}); no new edges, no new panics (`unwrap_or*`/checked arithmetic only in new code).

## For the owner (proposed texts; `docs/` not edited)

1. PRD 050 §4 Budget, §8 row 3, §10.2 — replace "with at least one line of tokens" / "≥1 line" with: "returns within the supplied budget and always advances `next_from`; incomplete batches may be empty mid-line (no ≥1-line guarantee). Highlight segments are canonical 4 KiB blocks clipped to the range; a block over the overlapping-node visit cap (8192; ERROR-node breadth cap 2048) drops its tokens deterministically on every path (the block decision is independent of slice start and budget); folds stop at the first gated segment and brackets fall back to the scanner."
2. PRD 050 §8 Pack startup — replace "≤ 5 ms per pack" with: "≤ 5 ms per pack on target hardware; usr1 VM measures rust ≈23 ms — bench on target hardware or adopt lazy/aspect registration before gating this budget."
3. PRD 050 §5/§9 (same-length desync, W10 LOW-2 deferred) — add failure row: "Text/edit desync: length is checked in-core (`E_PARSE`, pending edits kept); a same-length mismatch is prevented by the S1 adapter contract — `reparse` must be called with the exact text the recorded edits were applied to (checklist item). A future expected-text hash in the edit record would make this checkable in-core."
4. PRD 050 folds — add: "`folds_in` is a partial hint on pathological trees: scanning stops at the first gated segment, so beyond that point `folds_in` may diverge from the subset-of-`folds()` property (documented in code; normal documents unaffected)."

## Disagreed / corrected (with measurements)

- LOW-2 sketch arithmetic: `BracketToken` is 12 B, so 70,000 tokens measure 840,000 B by length (< cap) — the len-based bound retains an over-cap *allocation* (capacity 1,572,864 B) rather than an over-cap length. The capacity fix and the allocation-asserting test above are the discriminating form. (The pre-existing W10 test also already failed if the cap were simply removed — its JSON path collects whole-document — but did not measure capacity.)
- LOW-1 sketch (gate memoisation only) is insufficient on this shape: after gate-only memoisation slicing still advanced ~17 B/call because each call's query cursor re-enumerates ~1,000 enclosing captures before the first post-start capture. Closing it required the canonical-segment + block-token cache above; gate-only would have left the cumulative bound failing.
- W11 owner residual "cross-start gate alignment untested" is resolved by construction for highlight (canonical-block decisions), verified by slice fuzz at starts 0/17/4097/8192 above.
