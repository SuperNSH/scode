# W68b — bench rows the parity matrix found missing (100-05, 090-31) + stale register row

| | |
|---|---|
| Status | active |
| Owner | w68-bench agent (orchestrator t5g) |
| Last updated | 2026-12-17 |
| Depends on | `research/notes/w67-parity.md` rows 100-05, 090-31, 050-31; `crates/scode-bench/src/scenarios.rs`; `research/notes/W1-bench-harness.md` |

## Rows
| row | change | bound |
|---|---|---|
| B-1 | Add harness rows on a **10 MB / 100k-line generated fixture** (generated at run time under `$TMPDIR`, never committed): `find_next_10mb_literal`, `find_next_10mb_regex` (PRD 100 §2: <= 30 ms p95 at load <= 3; quote p50/min too) | p95 bound 30 ms; method stated |
| B-2 | Add `list_dir_flat_100k_root` row (PRD 090 §13 explorer: flat 100k list) with its current measured number as the baseline and the budget line in the notes; do not loosen any bound | number + method |
| B-3 | `syntax_register_pack` budget row: the PRD line is <= 5 ms; W67b made it 0.0004 ms — add a paired `syntax_first_highlight_cold` row (one-time lazy compile, min 16.6 ms expected) so the cost stays visible, with a stated bound of <= 25 ms warm | 12/12 expected on a quiet box |
| B-4 | Update `--audit` output to print the method (fixture, load, p50/min/p95) per row in one line | — |

## Verification
`cargo run --release -p scode-bench -- --all --audit` on a quiet moment (load <= 3; wait for it): quote every
row; 12/12 or state exactly which row and why. Clippy, fmt, `cargo test -p scode-bench`.

## Rules
- Worktree `../scode-wt-w68-bench` on `opt/w68-bench` from `feat/root-core` HEAD. Only `crates/scode-bench/**` may change.
- `export TMPDIR=$HOME/cache/tmp CARGO_TARGET_DIR=$HOME/cache/w68-bench-target PATH=$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH` in every shell; wait for >= 3 GiB free before cargo; `CARGO_BUILD_JOBS=3`; never two cargo builds at once; never `/tmp`.
- No `docs/` or `specs/` edits. No subagents.

## Deliverable
`research/notes/w68-bench.md`. Commit on `opt/w68-bench`; then exactly:
`hc send t5g 'w68-bench: DONE <n_rows>/<n_reverted> harness <n>/12 <headline>'`.
