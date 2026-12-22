# W8-fix-syntax — close the W7 review findings for scode-syntax / scode-languages

| | |
|---|---|
| Status | Done — all 8 W7 findings CLOSED (0C / 3H / 2M / 3L) + 1 extra fuzz-found guard |
| Owner | W8-fix-syntax agent |
| Last updated | 2026-12-14 |
| Depends on | `research/notes/W7-review-syntax.md`, `research/briefs/W8-fix-syntax.md`, PRD 050, ADR-0007/0011 |

## Findings

| # | severity | status | fix (file:line) | regression test + failing assertion seen on pre-fix code |
|---|---|---|---|---|
| H1 | HIGH | CLOSED | `document.rs:473` `pending_len` field, `:523` `edited` carries it across calls, reset on open/reparse (`:602`) | `h1_multi_call_edited_at_evolving_eof_all_recorded` — `assertion left == right failed: left: 1, right: 3` (acceptance.rs:631) |
| H2 | HIGH | CLOSED | `document.rs:165` 4 KiB scan segments, `:675` `checked_add` optional deadline, per-capture + between-segment check with stop only strictly past `range.start`; first-line floor removed | `h2_highlight_budget_bounded_on_huge_first_line` — `1ms budget took 2.606752398s on a huge first line` (also x-only no-match line case) |
| H3 | HIGH | CLOSED | `engine.rs:249` cache insert only `if batch.complete` | `h3_engine_does_not_cache_incomplete_batches` — `generous call must not get the cached incomplete batch` |
| M1 | MEDIUM | CLOSED | `document.rs:869` skip `is_missing()`, non-unit-width, wrong-direction/non-bracket captures | `m1_brackets_at_unclosed_code_skips_missing_nodes` — `assertion left == right failed: left: 19, right: 21` |
| M2 | MEDIUM | CLOSED | `document.rs:68` `desync_err`, `:558` reject `text.len() != pending_len` with `E_PARSE`, pending edits kept | `m2_reparse_rejects_length_desync_with_pending_edits` — ``called `Result::unwrap_err()` on an `Ok` value: [ByteRange { start: 8, end: 14 }]`` |
| L1 | LOW | CLOSED | `document.rs:675` overflow → `None` deadline (collects to end), never `started` | `l1_duration_max_budget_completes` — `Duration::MAX must complete, not stop at line 1` |
| L2 | LOW | CLOSED | `engine.rs:36,113,115,338` global seq LRU, running `cached_bytes_total` (O(1)), `:41` capacity+struct byte count | `l2_global_eviction_evicts_oldest_entry_not_largest_cache` — `assertion left == right failed: left: 10485760, right: 125829120`; `l2_batch_bytes_counts_capacity_not_just_len` |
| L3 | LOW | CLOSED | `engine.rs:128,311` opportunistic `prune_idle_at` in `insert` (every call) and `highlight` (spares requested id) | `l3_insert_and_highlight_prune_idle_docs_opportunistically` — `insert must prune idle-aged docs` |
| X1 | fuzz-found | CLOSED | `document.rs:570` never seed a parse from an ERROR tree (fresh parse instead; no double parse) | `reparse_error_tree_falls_back_to_fresh_parse` — failed with guard reverted: `sexp mismatch for "f fn n f() { let s =xotacket)\";}//é …"` (`doc` tree had reused ERROR subtrees vs fresh parse) |

Also added tests for new APIs: `folds_in_viewport_subset_and_whole_equals_folds` (acceptance.rs:815), `brackets_cache_invalidated_on_reparse` (acceptance.rs:857).

## Optimizations (Divan, release, this VM, `CARGO_TARGET_DIR=$HOME/cache/w8-syntax-target`)

| Bench | Before median | After median | Note |
|---|---|---|---|
| `highlight_slice_budget_respected` (1 ms, 10k lines) | 905.9 µs | 905.6 µs | unchanged; budget still met, fixture concatenation test passes |
| `brackets_at_1k` (new, opt #3) | 665.1 µs | 480.2 ns | per-revision token cache; first call/revision still ~665 µs, repeats ~0.5 µs |
| `input_edit_at_end_1k` (new, opt #5) | 48.08 µs | 29.0 µs | single-pass `points_at` (`document.rs:93`); range across runs 22–31 µs |
| `fold_query_1k` (whole doc) | 612.6 µs | 667.4 µs | unchanged (noise) |
| `fold_query_1k_viewport` (new, opt #4, 4 KB window) | — | 118.1 µs | 5.7× faster than whole-doc `folds()` |
| `initial_highlight_1k_lines` (≤30 ms) | 2.814 ms | 2.666 ms | unchanged (noise) |
| `incremental_reparse_1char_1k` (≤8 ms p95) | 284.9 µs (p95 probe 1.230 ms) | 241.5 µs (p95 probe 1.240 ms, max 12.3 ms, 500 samples) | unchanged |
| `edited_record_only_100` | 103.9 µs | 108.9 µs | noise |
| full-document highlight (probe, not Divan) | 1k: 1.30 ms, 10k: 12.82 ms | 1k: 1.14 ms, 10k: 12.96 ms | 4 KiB segments cost ~1% (1 KiB segments cost +18%/+36%) |
| `register_pack` (≤5 ms, MISS) | 23.53 ms | 23.61 ms | unchanged; rust `Query::new` cost, needs owner decision (below) |

Budget probes at 1 ms budget (pre-fix → post-fix first call / worst of 50 follow-up slices): `(`×20k+`fn` 238.8 ms → 0.91 / 2.07 ms; `(`×100k+`fn` 6.32 s → 0.98 / 7.22 ms; x-only 100 KB line 28.0 ms → 1.01 / 1.29 ms; x-only 220 KB line 63.5 ms → 1.02 / 1.53 ms; mappable 208 KB one-liner 28.3 ms → 0.91 / 0.91 ms; `(`×50k first line + 10k lines (W7: 2,318 ms) → 0.94 / 4.34 ms; control 10k lines 0.91 ms → 0.90 / 0.96 ms. Worst single call seen in fuzz: 8.3 ms (limit 25 ms). Dense pathological lines advance one capture per call (each call's cursor restart dominates); progress is guaranteed but such a 100k-paren line needs many calls to finish -- per-call latency is what is budgeted.

## Fuzz re-run (W7 seed 8675309, release scratch crate `$HOME/cache/w8-syntax/fuzz`, final code)

W7 330 s: 25,075 cases / 359,469 edits / 256,914 reparses / 1,812 failures (H1/M1 categories).
W8 190 s (final code, 4 KiB segments): 106,091 cases / 1,725,653 edits / 689,714 reparses / 13,940,916 `brackets_at` calls / 4,249 budget calls / max single budgeted call 5.5 ms — **0 failures** in every category: bracket 0, sexp 0, token 0, reparse 0, final 0, slice 0, budget 0, panics 0, edited-10k (per-call and single-batch) 0. Categories now reporting zero: all W7-failing ones (sexp, bracket doc-checks, token-after-gap, final, edited-10k, tiny-budget). Earlier runs: 200 s with a since-removed double-parse guard 0 failures; 90 s guard-1-only 0 failures over 328,660 reparses.

## For the owner (no docs/specs edited by this task)

1. **PRD 050 §8 `register_pack` ≤5 ms/pack**: measured 23.34 ms median for rust on this VM (JSON 13.6 µs); W7 estimates 17–19 ms with lazy optional-query compile + active-pack-only registration. Proposed amendment: "The 5 ms `register_pack` budget applies per non-rust pack and to the JSON builtin pack. For tree-sitter-rust the rust grammar's `Query::new` cost exceeds 5 ms on the reference VM; registration is gated on target hardware, or compile folds/brackets lazily on first aspect use and register only the active pack at startup." (Do not gate CI on 5 ms for rust here.)
2. **PRD 050 §8 highlight budget**: amend "always makes progress (at least one token)" to: "An incomplete batch advances `next_from` past `range.start`; its token list may be empty when every capture in the window is unmappable or the first scan segment has no matches. There is no first-line guarantee: a single huge or pathological line stops mid-line with `complete=false`." (Matches new `Document::highlight` doc and NSH's ability to accept an empty token list.)
3. **PRD 050 §4 60 s idle drop**: amend to state pooled documents are dropped on the next `insert`/`highlight` call after 60 s idle (`prune_idle` is the explicit sweep), or by an adapter sweep; no background thread exists in the synchronous engine.
4. **PRD 050 §4 `guess()` / capability claim**: cores deliberately do not implement NSH's `guess()` trait; track as S1 `scode-native` adapter work rather than present tense.
5. **ADR-0011**: `tree-sitter-highlight::HighlightConfiguration` now buys compile-time query validation at ≈0 warm cost (W7 measurement); decide pin-vs-plain-`Query` on validation semantics alone. No ADR amendment needed for TLA (syntax has none; PRD 120 exemption).
6. **W7 template**: the "090 §2 signatures" citation is wrong (090 is workspace I/O); syntax contracts live in the W5 brief + PRD 050.

## Disagreements / notes

- W7 H2 fix sketch suggested keeping a first-line progress guarantee; we guarantee progress via `next_from > range.start` only (no first-line floor), because a non-empty token list cannot be guaranteed for a pathological line and NSH accepts an empty list. Behaviour matches the acceptance slicing test.
- W7 attributed all 1,812 fuzz failures to H1/M1. After fixing H1/M1, fuzz exposed an additional tree-sitter error-recovery reuse divergence (X1): seeding a parse from an ERROR tree can differ from a fresh parse even with a correct edit. Fixed by never seeding from an error tree (single fresh parse on error text); no double parse, so the p95 probe stays at 1.21 ms (adding a post-error fresh redo raised p95 to 3.53 ms and was dropped after a 90 s fuzz showed it unnecessary).
- Engine cache keeps `TokenBatch` by value (W7 opt #6 suggested `Arc<TokenBatch>`); not in the brief's required optimization list and would change the public cache API — DEFERRED, hit cost unchanged (~0.16 ms for 13k tokens, reported by W7).
- `Document::folds_in(range: ByteRange)` added as the viewport variant (public API addition, documented); `folds()` unchanged. `Document::brackets_cache` uses `RefCell` so `brackets_at(&self)` stays infallible; `Document` remains `Send` and `!Sync` as before.
- `#![forbid(unsafe_code)]` + `#![deny(missing_docs)]` kept; no new panics; dependency direction unchanged. `cargo tree -e normal -p scode-syntax -p scode-languages --depth 1`:
  `scode-languages v0.1.0 -> {scode-proto, scode-syntax}`; `scode-syntax v0.1.0 -> {scode-proto}` (grammar crates only in scode-languages). No tokio/nsh/scode-doc/lsp-types/serde_json; grep for `std::fs|Command::|env::|std::thread` in both src trees returns nothing (rc=1).