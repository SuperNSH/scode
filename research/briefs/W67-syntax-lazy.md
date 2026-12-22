# W67b — syntax: lazy highlights compile (+ prewarm) to reach the 5 ms `register_pack` line honestly

| | | |
|---|---|---|
| Status | active |
| Owner | w67-syntax-lazy agent (orchestrator t5g) | |
| Last updated | 2026-12-17 | |
| Depends on | `research/notes/w30-fix-syntax.md` (floor analysis), `docs/prd/050-syntax-intel.md` §8, `research/notes/ROOT-CORE-SUMMARY.md` §13 | |

## Background (verified)
`register_pack` is 17 ms p50 against a 5 ms budget; the measured floor is the eager `Query::new` of the
94-pattern Rust highlights query (`crates/scode-syntax/src/pack.rs:205`, direct `Query::new` min 16.6 ms). Folds
and brackets already compile lazily. The remaining eager compile is the only reason the line is missed.

## Rows
| row | change | must keep / red-first |
|---|---|---|
| **S-L1** | Compile the highlights query lazily on first `highlight_at`/first use for the language, behind `OnceLock`/equivalent per pack (thread-safe, no lock on the hot path after compile) | `syntax_register_pack` p50 **<= 5 ms** (red-first: quote the pre-fix p50); golden token output byte-identical on the rust/typescript/python fixtures (differential: tokens before vs after) |
| **S-L2** | `prewarm_highlights(lang)` (and a `prewarm_all_for(root)` that prewarms the languages of the files visible at open) so the UI can pay the 17 ms off the keystroke path, in parallel; document that first highlight without prewarm pays the compile once | first-highlight cost with and without prewarm measured (min + p50) |
| **S-L3** | Lazy compile must not block the first keystroke: if compile is in progress on another thread, the highlight call for that language returns the previous tokens (or none) rather than waiting; no busy-wait | test: concurrent first-highlight + typing; `reparse_1char` p95 unchanged (<= 8 ms) |
| **S-L4** | Memory: a compiled-but-unused query must be droppable on `unregister`/language switch without leaking the `OnceLock` cell (e.g. `OnceLock` inside an `Arc` in the pack entry replaced on re-register) | test: register → highlight → unregister → re-register compiles once and the old pack is dropped (weak ref) |

## Verification
- `cargo bench -p scode-syntax` + the harness row (`cargo run --release -p scode-bench -- --all --audit`) on a
  quiet moment: 12/12 expected — quote the row.
- Full crate tests, `--ignored` p95 probe, clippy, fmt, whole workspace at the HEAD total (931) + new, 0 failed.
- Owner amendment text (do not edit docs): PRD 050 §8 register line → "<= 5 ms p50 warm; the 94-pattern Rust
  highlights query compiles lazily on first use (min 16.6 ms once) or in parallel via `prewarm_highlights`."

## Rules
- Worktree `../scode-wt-w67-syntax-lazy` on `opt/w67-syntax-lazy` from `feat/root-core` HEAD.
- `export TMPDIR=$HOME/cache/tmp CARGO_TARGET_DIR=$HOME/cache/w67-syntax-target PATH=$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH` in every shell; wait for >= 3 GiB free before cargo; `CARGO_BUILD_JOBS=3`; never two cargo builds at once; never `/tmp`.
- No `docs/` or `specs/` edits. No subagents. `#![forbid(unsafe_code)]`, `#![deny(missing_docs)]`, no panics on public input.

## Deliverable
`research/notes/w67-syntax-lazy.md` with red-first quotes, before/after numbers (p50/min, method), the harness
row, owner amendment text. Commit on `opt/w67-syntax-lazy`; then exactly:
`hc send t5g 'w67-syntax-lazy: DONE <n_rows>/<n_reverted> register <ms> ms, harness <n>/12 <headline>'`.
