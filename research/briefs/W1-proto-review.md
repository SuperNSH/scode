# Brief W1-proto-review — Audit & Optimization Analysis of `crates/scode-proto`

Repository: `/home/thragg/nsh/scode` (branch `feat/root-core`).
Scope: **READ-ONLY on code**. Write ONLY `research/notes/W1-proto-review.md`. Do NOT edit any `.rs` or `.toml` files.

## Tasks
1. Read `crates/scode-proto/src/*.rs`, `crates/scode-proto/tests/proto_props.rs`, and `crates/scode-proto/benches/proto_bench.rs`.
2. Verify all invariants against `docs/prd/030-architecture.md` (§4, §7, §8) and `docs/project-structure.md` (§2–§3):
   - `#![forbid(unsafe_code)]`, `#![deny(missing_docs)]`
   - All 11 `ErrorCode` variants & exact strings
   - Zero panics on overflow/u32::MAX/inverted ranges/invalid inputs
   - No `serde_json::Value`, `tokio`, `nsh` in public API or normal deps
3. Inspect the hot paths and benchmarks (`range_validation`, `text_edit_new_len_utf16`, `doc_delta_single_edit`, `doc_delta_multi_edit`, `coalesce_edits`, `config_merge`, `json_round_trip`) and list concrete, ranked micro/algorithmic optimizations (e.g., ASCII fast-path / SWAR UTF-16 length counting, `#[inline]`, cold error paths `#[cold]`, avoiding redundant allocations in `coalesce_edits`, struct field layout / size reduction, `Copy`/`const fn` opportunities).
4. Write a concise report (≤ 70 lines) to `research/notes/W1-proto-review.md` with:
   - Verdict: PASS or CHANGES NEEDED
   - Correctness findings (if any, with `file:line`)
   - Ranked optimization opportunities with expected speedup and exact implementation sketch.

Do NOT start subagents. Do NOT edit Rust files.
