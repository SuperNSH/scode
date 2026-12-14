# W9-review-syntax — re-check of scode-syntax + scode-languages after the W8 fix wave

| | |
|---|---|
| Status | Done — **CHANGES NEEDED** (0 critical / 1 high / 1 medium / 2 low) |
| Owner | W9-review-syntax agent |
| Last updated | 2026-12-14 |
| Depends on | `research/notes/W7-review-syntax.md`, `research/notes/W8-fix-syntax.md`, `research/notes/W3-review.md`, `docs/prd/050-syntax-intel.md`, ADR-0007, ADR-0011 |

Verdict: **CHANGES NEEDED**. Eight of nine W8 fixes verify cleanly in merged code, tests, and 330 s differential fuzz, but the H2 highlight-budget fix is incomplete for a new shape (unclosed deeply nested JSON arrays, and MEDIUM below: folds/brackets traversals share the same unbounded-cursor root cause), plus one flaky test assertion and the documented same-length M2 residual.
Method (all commands with TMPDIR=$HOME/cache/tmp, CARGO_TARGET_DIR=$HOME/cache/w9-syntax-target): read all src of both crates + acceptance tests + benches + PRD 050/ADR-0007/0011; `cargo test -p scode-syntax -p scode-languages` 37 passed/1 ignored (12+3 unit, 22 acceptance), release --ignored p95 probe median 205.8 µs/p95 1.388 ms/max 11.1 ms (500 samples); clippy `-D warnings` clean (one pre-existing workspace-manifest unused-dep warning, not these crates); suites 5x `--test-threads=32`: 4 clean, 1 flake (LOW-1, reproduced on demand); `cargo test --workspace --no-fail-fast` 440 passed/0 failed/3 ignored; grep: no `std::fs`/`Command`/`env::`/`thread`/locks in src, `#![forbid(unsafe_code)]` both crates, no non-test `unwrap`/`expect`/`panic!` (only `unwrap_or*`). Src is byte-identical to the W8 merge (`git diff fa0ef2e..HEAD` = only the two H2-test bound-scaling commits).

## Fix verification: W7 findings -> W8 fixes in merged code

| Finding | Verdict | Evidence (merged code; regression test meaningful?) |
|---|---|---|
| H1 multi-call edited() drops | VERIFIED | `pending_len` tracked across calls `document.rs:475,525-540`, reset `:508,606`. Test `h1_..._all_recorded` (acceptance.rs:631) asserts pending==3 after 3 EOF appends + fresh-equal reparse — discriminating, non-tautological. Fuzz h1_evolving_eof 207/0. |
| H2 highlight budget overshoot | WEAK (incomplete) | 4 KiB segments `document.rs:167`, per-capture+segment checks `:691,702`, no first-line floor. Test `h2_..._huge_first_line` (acceptance.rs:660) covers W8 shapes and is discriminating (25 ms release / 500 ms debug bound), but misses deep-ERROR-tree segments — see HIGH-1. Fuzz h2_budget 4 failures, all the missed shape. |
| H3 engine caches incomplete | VERIFIED | Insert only `if batch.complete` `engine.rs:249`. Test `h3_...` (acceptance.rs:720) runs zero→generous→zero vs direct full tokens. Fuzz h3_engine_cache 201/0 incl post-reparse same-range freshness. |
| M1 MISSING-node brackets | VERIFIED | Skip `is_missing()`/non-unit/wrong-direction `document.rs:871`. Test `m1_...` (acceptance.rs:755) asserts real `{` pairs real `}` (width+text) and unclosed `(` gives None. Fuzz brackets_incomplete 92 cases, every offset, pair invariants 0 failures. |
| M2 reparse trusts pending edits | VERIFIED (length scope) | `desync_err` `document.rs:68`, reject `text.len() != pending_len` `:559-560`, pending kept. Test `m2_...` (acceptance.rs:775) asserts E_PARSE + pending kept + correct reparse fresh-equal. Fuzz m2_mismatch 192/0. Same-length residual is LOW-2 (documented `document.rs:551-556`). |
| L1 Duration::MAX deadline | VERIFIED | Overflow → `None` deadline `document.rs:677` (never `started`). Test `l1_...` (acceptance.rs:797) asserts complete + tokens==full under Duration::MAX. |
| L2 global LRU/byte accounting | VERIFIED* | Seq LRU `engine.rs:338`, running total `:113,272`, capacity bytes `:41`. Tests `l2_...` (engine.rs:441,487): global-eviction test is synthetic-entry (bypasses public insert path) — *weak as a test*, but public-API probe here (80k distinct ranges, 30k-fn doc): total plateaus 8,388,400 B ≤ 8 MiB cap, invalidate→0, remove→0, 0 violations. |
| L3 caller-only pruning | VERIFIED | Opportunistic prune in insert `engine.rs:133` and highlight `:216` (spares requested id). White-box test `l3_...` (engine.rs:407) backdates `last_used`, asserts both paths prune. Note: `document_mut` (:193) touches but does not sweep others (owner note). |
| X1 ERROR-tree seeding | VERIFIED | Never seed from error tree `document.rs:572-576` (fresh parse instead). Test `reparse_error_tree_...` (acceptance.rs:894) is a concrete minimal replay vs fresh. Fuzz transitions: clean→error 372/0, error→clean 90/0, error→error 5739/0, clean→clean 191/0. |

## Findings by severity

- HIGH-1 (H2 residual) — Highlight budget unbounded on unclosed deeply nested JSON arrays. `Document::highlight` bounds work per 4 KiB *byte* segment (`document.rs:167,690-715`), but a single `captures.next()` (`:699`) over a segment inside a deep ERROR subtree is not interruptible and its cost grows with whole-tree depth, not segment bytes: JSON `[`×N+`1` at 1 ms budget (release) took 9.3 ms @N=4000, 30.8 ms @6000, 36.4 ms @8000, 85.7 ms @12000, 234 ms @20000 (pure `[`×100000: 5.99 s first call, next_from=4096, 0 tokens); closed `[`×20000+`]` takes 1.77 ms, so the trigger is specifically the mid-typing unclosed/ERROR shape. Fuzz: h2_budget 4/276 failures, all this shape (234–372 ms vs 25 ms assert), max_budget_ms=371.88. Rust `let x = (`×1000+`1;` also took 16.5 ms @1 ms budget. Fix: bound per-segment *node visits*, not bytes — preflight overlapping-node count per segment with an iterative TreeCursor (hard cap, e.g. 8k); on cap, stop incomplete at segment_end (deterministic rule ⇒ sliced==full still holds; tokens in pathological segments are dropped and documented). Add acceptance probe: JSON `[`×20000+`1` (and pure `[`×20000) at 1 ms must return ≤25 ms release with next_from advanced.
- MEDIUM-1 — Unbudgeted query traversals in `folds()`/`folds_in()`/bracket-token collection have the same unbounded-cursor cost on deep/ERROR trees. Measured first-call (release): `folds()` rust nested `fn f() {`×20000 = 896 ms (returns 1 fold), JSON `{"a":`×20000 closed = 603 ms (0 folds), JSON `[`×20000 closed = 207 ms (0); `folds_in(0..4096)` (the new viewport API, `document.rs:750-778`, single `matches()` sweep at `:764`) = 241 ms on JSON `[`×20000+`1` and 268 ms on Rust `let x = (`×20000 error tree (closed-deep windows are 6–16 ms, still >1 ms); `brackets_at` first call per revision (`document.rs:850-855` whole-doc collect) = 255 ms on that Rust error tree, 51 ms on rust-block-nested×20000, 14 ms on rust-array-closed×20000 (repeats are ~0.5 µs via the per-revision cache `:828-844`). No deadline/node cap exists on these paths, and folds_in's viewport promise is defeated exactly on incomplete code being typed. Fix: node/time cap inside the matches/captures loops — folds are hints (PRD 050 §5), so return partial folds on cap; for brackets, collect in an expanding window around the caret (or cap + scanner fallback) instead of whole-doc. Add deep/error acceptance probes with owner-set bounds.
- LOW-1 — Flaky slicing test asserts the pre-H2 contract. `highlight_slicing_progresses_and_concatenates_to_full` (acceptance.rs:448) asserts every incomplete batch is non-empty, but H2 deliberately allows empty incomplete batches (`document.rs:627-633` doc; progress is via next_from). Reproduced: full acceptance at `--test-threads=32` failed on run 1 of a capture loop with `incomplete batch must carry at least one token` (acceptance.rs:448), while the isolated test passed 12/12 — the 50 µs debug budget under 32-thread contention legitimately expires in an unmappable-only window. Product behavior is correct (fuzz slice_concat 217/0 incl 0 µs budgets); the test is wrong/flaky. Fix: drop the non-empty assertion (keep progress + concatenation assertions), mirroring the ba7594e profile-scaling of the H2 test.
- LOW-2 — M2 same-length desync remains undetectable (documented residual, not a W8 regression). Length-mismatched reparse is rejected (fuzz 192/0), but a same-length unrelated text is accepted and 29/95 fuzz probes then diverged from a fresh parse (sexp mismatch) with no signal, exactly as the code doc warns (`document.rs:551-556`). InputEdit carries no inserted text, so the core cannot detect this from edits alone. Fix is contractual: S1 adapter must reparse with the exact text it applied edits to (checklist item); optionally a future API could carry an expected-text hash from NSH. No core change required for M2 closure.

## Fuzz (scratch crate under $HOME/cache/w9-syntax, release, 330 s, seed 20261214; deleted after)

Top-level iterations 1,939; incl. subcategory records 8,463 recs. Failures by category: random_seq 581/0 (sexp+tokens vs fresh after every reparse, brackets checked on 25% of steps), h1_evolving_eof 207/0, m2_mismatch(length) 192/0, h3_engine_cache 201/0, slice_concat 217/0 (budgets 0/1/10/50/200/1000 µs, progress+window+concat==full), brackets_incomplete 92/0 (all offsets, width/family/order invariants), folds_in 37/0 + not-subset 37/0, input_edit_oracle 31 cases×200 = 6,200 point comparisons/0, bogus_input_edit_panic_hunt 37 cases×5 edits (random bytes + row/col incl usize::MAX/4 points, catch_unwind) 0 panics, x1_dedicated 68/0. Only failing category: h2_budget 4/276 (HIGH-1 shape); informational m2_same_len_accepted 95 recs, 29 sexp mismatches (LOW-2). All W7-failing categories (sexp, bracket, token-after-gap, final, edited-10k-class, tiny-budget) are 0 except the H2 shape above. Isolated probe-h2 sweep (16 shapes × 3 sizes × {rust,json}, separate process each): only JSON `[`-family exceeded 25 ms.

## Benches (Divan, release; W9 run2 median vs W8 after-median; budget verdict)

| Bench | W8 after | W9 run2 median | Δ | Budget |
|---|---|---|---|---|
| initial_highlight_1k_lines | 2.666 ms | 3.019 ms (fastest 2.64) | +13% | ≤30 ms PASS |
| incremental_reparse_1char_1k | 241.5 µs | 327.8 µs (fastest 206.9) | +36% flag | p95 probe 1.388 ms ≤8 ms PASS |
| fold_query_1k | 667.4 µs | 741.2 µs | +11% | ≤1 ms PASS |
| fold_query_1k_viewport | 118.1 µs | 192.6 µs (fastest 117.3) | +63% flag | — |
| register_pack | 23.61 ms | 25.68 ms | +9% | ≤5 ms MISS (known, owner decision) |
| highlight_slice_budget_respected | 905.6 µs | 905.4 µs | 0% | 1 ms slice PASS on fixture |
| edited_record_only_100 | 108.9 µs | 116.8 µs | +7% | — |
| brackets_at_1k | 480.2 ns | 520.7 ns | +8% | cache-hit median (first call ~0.96 ms slowest sample) |
| input_edit_at_end_1k | 29.0 µs | 30.3 µs | +4% | — (W8 #5 single-pass verified) |

Flags >20%: incremental +36% and viewport +63% medians, but run1 medians differed (372 µs / 123 µs) while *fastest* samples match W8 (206.9 µs / 117.3 µs) and no src changed since W8 — environmental/VM noise, no attributable code regression; re-measure on target hardware before gating.

## Ranked remaining optimizations

1. Node-visit caps for highlight segments + folds_in/folds + bracket collection (HIGH-1/MEDIUM-1 fixes; also removes the 250 ms–6 s worst cases). Proof: new deep/ERROR acceptance probes ≤25 ms plus existing slice-concat/fuzz categories staying 0.
2. Bracket token collection: expanding-window around caret instead of whole-doc on first call per revision (51–255 ms worst cases above), and bound brackets_cache retained bytes like the token cache (est. 16 B/token, unmeasured; currently unbounded per pooled doc until edit/reparse/prune).
3. Engine cache lookup is a linear `rposition` scan over the per-doc deque (`engine.rs:230`); at the 8 MiB cap (~35k entries in the 80k-range probe) every miss scans all entries. Index key (revision,range)→slot (est. saving unmeasured); keep seq-LRU via the deque order.
4. `register_pack` rust ≈25.7 ms vs 5 ms budget (MISS unchanged): lazy folds/brackets + active-pack-only registration saves only ~3.9 ms (W7 components) — needs the owner ADR/budget decision below, not more micro-work. Engine `Arc<TokenBatch>` hit-clone removal remains deferred from W8 (hit cost ~0.16 ms/13k tokens, W7 measurement).

## Owner notes

- PRD 050 §8 still promises highlighter calls return “≥1 line” of tokens and register ≤5 ms/pack; the W8-proposed amendments (empty incomplete batches allowed mid-line; rust register budget gated on hardware/lazy registration) remain unapplied — decide and amend docs (this review edited no docs/code).
- Idle sweep triggers: insert/highlight prune (L3 verified), but `document_mut` (`engine.rs:193`) does not sweep other idle docs — add it there too if the adapter drives edits without engine-highlight calls.
- No ADR/TLA changes needed for syntax (PRD 120 pure-parser exemption stands); the deep-ERROR-tree traversal bound belongs in the proptest/fuzz corpus permanently (add JSON `[`×20000+`1` shape to the h2 test).
