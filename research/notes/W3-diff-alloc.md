# W3-diff-alloc — report
| | |
|---|---|
| Status | Done — audit PASS; committed on `opt/w3-diff-alloc` (not pushed) |
| Owner | W3 agent |
| Last updated | 2026-12-14 |
| Depends on | `research/briefs/W3-diff-alloc.md`; `research/notes/W2-hash-diff.md` |

## Attribution (scratch profiler replicating tier 2 on the exact bench fixture; tier-1 trim leaves window 43645..218545 = 174,900 B, ~3120 lines, since scattered edits sit at 1/6 and 5/6)
| Component (per call, steady state) | Bytes |
|---|---|
| Line interner `HashMap::with_capacity(5466)` + intern | 227,976 measured incl. probe clones; ~203,016 map alone |
| imara Histogram internals (`token_occurrences` + `ListPool`, fresh per call) | 30,404 |
| Old line-start `Vec` (whole rope, fresh per call) | 32,832 |
| New line-start `Vec` (whole new text; 16,384 measured on window slice) | ~32,768 |
| Hunks collect / window copy (reused) / final edits+utf16 | 128 / 64 / 504 |
| (Rejected) imara Myers for tier 2 | 127,212 |
Profiler replication summed to 302,028 B/op warm vs bench binary's 363,660 before (alternating-direction harness). Dominant: per-call interner map, line-start vecs, then Histogram internals.

## Changes (`crates/scode-doc/src/diff.rs` only under `src/`; `verify_whole` + single-edit fallback unchanged)
- `DiffScratch` now owns old/new line-start buffers (fill-in-place), the tier-2 line table, hunks vec (tiers 2+3), and bounded-Myers work arrays; `clear()` invalidates/clears all, capacities kept.
- Tier-2 interner: open-addressing `Vec<LineInternEntry>` in scratch — word hash + byte-verified equality, grows by doubling at load > 1/2, generation-bumped per diff; holds only hashes/offsets, no borrowed keys, no unsafe.
- Tier-2 diff: bounded Myers (D <= 256 + snake-step budget) over the token middle on scratch trace/flags; abort falls back to imara Histogram exactly as before.

## Before -> after (scode-bench release `--audit`, this machine)
| Scenario | p95 before | p95 after | allocs before->after | bytes/op before->after |
|---|---|---|---|---|
| diff_256kb_scattered | 0.556 ms | 0.367 ms (runs 0.32-0.39) | 21 -> 17 | 363,660 -> 1,144 |
| diff_10mb | 3.876 ms | 4.153 ms (runs 4.15-4.92, noise) | 31 -> 30 | 31,770 -> 31,642 |
| diff_single_line_5mb | 1.579 ms | 1.487 ms (runs 1.49-1.57) | 31 -> 30 | 11,288 -> 11,160 |
Target met: 1,144 B/op < 20,000 at better p95, output-proportional. Tier-3 scenarios algorithmically unchanged (scratch hunks only; audit PASS vs 5.0 ms budget). 300 KiB scattered exceeds `diff_byte_cap` (256 KiB) -> tier 3, new edge test covers it.

## Rejected
- imara `TokenSource`/`InternedInput` (still per-call token vecs + interner/pool allocs, Histogram's ~30 KB remains) and imara Myers for tier 2 (127,212 B/op: preprocess vecs + kvec).
- Hash-only `(hash, len)` interner keys: distinct same-hash lines would merge tokens (correctness only via `verify_whole`, edits degrade) — byte-verified table chosen.
- Retaining the borrowed-slice `HashMap` in scratch: lifetimes forbid it without unsafe; the generation table replaces it.

## Verification
- `cargo fmt -p scode-doc` clean; `cargo test --workspace` all pass (scode-doc 29 unit incl. new bounded-Myers-vs-Histogram test; 14 `diff_edge_cases` incl. thread-local counting-allocator test asserting <20,000 B/op over 10 warm diffs + 300 KiB tier-3 test; 13 docsync props); external 600-case line fuzz reconstructed byte+utf16 exactly.
- `cargo clippy --workspace --all-targets -- -D warnings` clean; bench audit PASS (table above). Builds used `$HOME/cache/w3-diff-target` after `/tmp` tmpfs filled (per START-HERE).
