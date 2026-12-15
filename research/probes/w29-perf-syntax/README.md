# w29-perf-syntax probe

One binary, all atoms from `research/notes/w29-perf-syntax.md`: register
(Query::new per query file, HighlightConfiguration vs direct, pruned /
nopredicates / lazy variants, parallel scope compiles, cold first query),
reparse (edited / seeded / fresh / error-redo / changed_ranges, position
strata, 320-position DIAG classification), highlight/folds/brackets
(whole vs 4 KiB block, cached vs cold), plus EQUIV checks (pruned and
lazy tokens == full, block highlight == clipped full, incremental sexp
== fresh). Allocator: `src/alloc_tracker.rs` is a verbatim copy of
`crates/scode-bench/src/alloc_tracker.rs` (CountingAllocator counts
Rust-side allocations only; tree-sitter C allocations are invisible).

Re-run (from repo root, never /tmp):

```sh
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"
export TMPDIR=$HOME/cache/tmp CARGO_TARGET_DIR=$HOME/cache/perf-shared CARGO_BUILD_JOBS=4
cargo run --release --manifest-path research/probes/w29-perf-syntax/probe/Cargo.toml
```

Output lines: `RESULT <atom> n= p50_ms= p95_ms= min_ms= allocs_per_op=
bytes_per_op= cpu_ms_per_op=`, `DIAG*`, `EQUIV`, `COLD`, `CAPTURE`.
DIAG2/DIAG3 manual loops exclude Document/tree drop (~0.42 ms) from the
timed op; `measure`/`measure_prep` atoms include drop of the consumed
value inside the timed closure (flagged in the report).