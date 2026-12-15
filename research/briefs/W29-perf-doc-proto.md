# W29 — `w29-perf-doc-proto` = `w29-perf-doc-proto`: scode-doc + scode-proto to the floor

Depends on: common rules; `crates/scode-doc/src/**` (rope, diff, coords, shadow, hash), `crates/scode-proto/src/**`,
their tests/benches (`benches/doc_bench.rs`, `tests/docsync_props.rs`), `docs/prd/040-editor-substrate.md`
(budgets), ADR-0002 (delta contract), `specs/tla/DocSync.tla`.

Hot paths: `apply_edits` (ropey remove/insert per edit, `byte_to_line`, line-cache behaviour across edits),
diff (10 MB p95 4.48 ms vs 5 ms — within 10 % of budget: how much of it is the algorithm vs allocation vs
hashing; `memchr`/SIMD use; the `simd` feature of ropey on stable — what does it actually enable?), shadow
mirror sync, coords batch (UTF-8 ↔ UTF-16 ↔ line/col), per-line hash (algorithm, SIMD, cache), snapshot
(`Cow`? copy?), delta/Edit DTO encoding (`smallvec` inline capacity, `serde` derive cost vs hand-written),
`lines()`/`line_slice`/`chunks` iteration vs `to_string()` copies, grapheme/width ops. Invariants: DocSync
(mirror not ahead; revision monotonic), the UTF-16 edit contract for the Editor, the differential fuzz
oracles already in the tree (name them). Targets: every PRD 040 budget with margin; a floor statement per
path (e.g. "diff_10mb is at X % of a memcpy oracle over the same bytes").
