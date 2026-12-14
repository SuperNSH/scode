# Brief W1-bench-fixtures — Fixture Generators & Perf Harness Infrastructure in `crates/scode-bench`

Repository: `/home/thragg/nsh/scode` (branch `feat/root-core`).
Scope: **ONLY `crates/scode-bench/`**. Do NOT touch `Cargo.toml` (root), `crates/scode-proto/`, `crates/scode-doc/`, `docs/`, or git state.

## Required reading
- `AGENTS.md`
- `docs/prd/100-performance.md` (§2–§7)
- `benchmarks/README.md`

## Goal
Build the foundational modules of `crates/scode-bench` (without relying on `scode-doc` internals yet, since `scode-doc` is being built in the next step; keep `main.rs` compiling cleanly right now):

1. `crates/scode-bench/src/alloc_tracker.rs`:
   - Zero-dep global counting allocator wrapper around `std::alloc::System` using relaxed `AtomicUsize` counters (`alloc_count`, `realloc_count`, `dealloc_count`, `bytes_allocated`, `bytes_deallocated`, `live_bytes`, `peak_live_bytes`) with a lightweight RAII `AllocSnapshot` / `AllocDelta` measurement helper.
   - Must have minimal overhead and compile cleanly on Rust 2024.

2. `crates/scode-bench/src/stats.rs`:
   - Deterministic timing statistics engine matching `docs/prd/100-performance.md` §3–§4:
     - Computes `min_ns`, `p50_ns`, `p95_ns`, `p99_ns`, `max_ns`, `mean_ns`, `stddev_ns`, `outliers_3x_median` (never silently drops outliers!).
     - Throughput helper (`mb_per_sec`, `ops_per_sec`).
     - JSON result schema struct `BenchRecord` matching `docs/prd/100-performance.md` §4 Result Schema (`schema: 1`, `commit`, `date`, `machine`, `build`, `scenario`, `metric`, `fixture`, `unit`, `samples`, `p50`, `p95`, `p99`, plus `allocs_per_op`, `bytes_per_op`).
     - Clean comparison table printer (comparing current run against a saved baseline JSON file, computing exact `%` delta and speedup ratio `x`, flagging regressions > 5%).

3. `crates/scode-bench/src/fixtures.rs`:
   - Deterministic (fixed seed PRNG, no external rand crate needed — use a clean SplitMix64/XorShift64!) synthetic fixture generator covering ALL fixtures in `docs/prd/100-performance.md` §4:
     - `rust_lines(line_count: usize) -> String` (realistic Rust code: imports, structs, impls, doc comments, match arms, ~40–70 bytes/line) for 1k, 10k, 100k lines
     - `sized_code(target_bytes: usize) -> String` for 64 KB, 256 KB, 1 MB, 10 MB, 50 MB
     - `mixed_unicode(line_count: usize) -> String` (ASCII + CJK + 4-byte emoji surrogate pairs + combining marks + CRLF/LF mix)
     - `single_line_json(target_bytes: usize) -> String` (e.g. 1 MB / 5 MB single-line JSON!)
     - `crlf_document(line_count: usize) -> String`
     - `generate_typing_trace(base: &str, steps: usize, seed: u64) -> Vec<TraceStep>` (mix of single-char inserts, backspaces, word pastes, line splits, mid-file jumps, end-of-file typing, and occasional multi-edit format bursts)
     - `generate_sorted_positions(text: &str, count: usize, seed: u64) -> Vec<usize>` (e.g., 5,000 sorted byte offsets simulating a diagnostics storm)

4. `crates/scode-bench/src/main.rs`:
   - Wire modules + basic `--self-test` CLI mode verifying fixture determinism, allocator counter accuracy, and stats/JSON serialization.

## Verification (must ALL pass before reporting)
```sh
cargo fmt -p scode-bench
cargo test -p scode-bench
cargo clippy -p scode-bench --all-targets -- -D warnings
cargo run --release -p scode-bench -- --self-test
```

Write a concise report (≤ 40 lines) to `research/notes/W1-bench-fixtures.md`.
Do NOT start subagents. Do NOT commit or push.
