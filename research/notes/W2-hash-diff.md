# W2-hash-diff — report

| | |
|---|---|
| Status | Done — audit PASS; commits on `opt/w2-hash-diff` (not pushed) |
| Owner | W2 agent |
| Last updated | 2026-12-14 |
| Depends on | `research/notes/W1-doc-review.md` Findings 1, 3, 5 + Optimizations 4, 5, 6; `research/notes/W1-bench-harness.md` baseline |

## Correctness fixes (`crates/scode-doc/src/diff.rs`, `hash.rs`)
- Finding 1 (Tier-2 reconstruction): strict window expansion (last start `< prefix`, first start `> mid_end`), CRLF-straddle guard on prefix/mid-ends, symmetric-window + char-boundary validation with recompute fallback, and zero-alloc streaming `verify_whole` on Tier 2 **and** Tier 3 with fallback to the single `prefix..old_mid_end` edit. Invariant now unconditional.
- Finding 3 (bogus line starts): shape validation (non-empty, `[0]==0`, strictly increasing, in-bounds) plus tier-2 boundary/symmetry checks; invalid tables are ignored/recomputed, never panicked on.
- Finding 5 (interner leak): tier-3 chunk interner cleared every diff (capacity kept); tier-2 interns borrowed `&[u8]` line slices in a per-call local map (no owned line `String`s retained).

## Performance (`hash.rs`, `diff.rs`)
- 4-lane `FastHasher64`: 4 independent lanes over 32-byte blocks, 32-byte tail buffer => segmentation-independent (`hash_bytes == hash_rope` tested at every split offset + multi-chunk ropes).
- Tier-1: chunked slice `==` (SIMD memcmp) + `u64` XOR `trailing/leading_zeros` mismatch location; equality from `prefix == old_len && old_len == new_len` (no redundant full scan); reverse-cursor suffix walk.
- Tier-2: only the narrowed old window copied to reusable `old_window_buf`; lines split with `memchr2_iter` into borrowed slices; `memchr` line-start tables (no byte-loop scans).
- Tier-3 CDC over the narrowed middle only (no whole-doc line scan): Gear rolling hash (256-entry `[u64;256]` table, 2 KiB skip, ~8 KiB avg via low-6-bit mask evaluated every 128 B through a pair-combined table derived from `GEAR` — same predicate, since low gear bits depend only on the last 6 bytes — 64 KiB max, cuts delayed to char boundaries), each chunk hashed with 4-lane `FastHasher64` in the same pass (old side streamed over rope chunks, no 10 MiB copy), `imara-diff` on ~700 chunk tokens, hunk trim, streaming verify. Myers instead of Histogram: Histogram misaligned periodic-fixture tokens into 2 MiB insert/delete pairs; Myers gives the minimal script.

## Before -> after (scode-bench release, `--audit`, ms; allocs/op)

| Scenario | p50 | p95 | p99 | allocs/op | bytes/op |
|---|---|---|---|---|---|
| diff_256kb_scattered before | 1.5059 | 2.3359 | 3.7442 | 5804 | 683089 |
| diff_256kb_scattered after | 0.3467 | 0.3725 | 0.3870 | 21 | 363660 |
| diff_10mb before | 54.8593 | 63.3558 | 83.0567 | 2350.5 | 10979892 |
| diff_10mb after | 3.4749 | 3.9715 | 4.0561 | 31 | 31770 |
| diff_single_line_5mb before | 22.9666 | 37.3590 | 38.0055 | 393 | 252080 |
| diff_single_line_5mb after | 1.4175 | 1.8076 | 1.9749 | 31 | 11288 |

Verdicts: `diff_10mb` p95 63.36 ms FAIL (5.0 ms budget) -> PASS; brief targets met for 256 KiB (<=0.6 ms, <30 allocs) and single-line (<=2.5 ms); 10 MiB p50 3.47 ms meets the <=3.5 ms target, p95 3.97 ms on this noisy VM (repeated runs 3.6-4.6 ms) remains inside the 5.0 ms PRD audit budget.

## Verification
- `cargo fmt -p scode-doc` clean; `cargo test --workspace` all pass (scode-doc: 22 unit + 12 new `diff_edge_cases` + 8 props); `cargo clippy -p scode-doc --all-targets -- -D warnings` clean.
- New tests: 4 Finding-1 cases + CRLF/CR/emoji/EOF controls, bogus `&[0,2]` / `&[0,3,10,999999]` tables, Tier-3 insert-shift, 120-case deterministic fuzz, 50-diff interner bound, hasher split-at-every-offset.
- Audit command exit 0 (table above). Hash values changed by the 4-lane redesign (internal consistency only; no golden values in repo).