# W1-bench-fixtures — report

| Status | Done — verified locally, not committed |
| Owner | W1 agent |
| Last updated | 2026-12-14 |
| Depends on | `docs/prd/100-performance.md` §2–§7, `benchmarks/README.md` |

## Delivered (`crates/scode-bench/src/` only; crate `Cargo.toml` unchanged, no `scode-doc` use)
- `alloc_tracker.rs`: `CountingAllocator` wrapping `System`; relaxed `AtomicUsize` counters (`alloc_count`, `realloc_count`, `dealloc_count`, `bytes_allocated`, `bytes_deallocated`, `live_bytes`, `peak_live_bytes`); `AllocSnapshot`/`AllocDelta`/`AllocGuard` (RAII). Realloc counts only growth/shrinkage deltas, so `live = allocated − deallocated`.
- `stats.rs`: `StatsSummary` (min/p50/p95/p99/max/mean/population-stddev, `outliers_3x_median` + sample list, never dropped; nearest-rank percentiles, documented); `mb_per_sec` (MB = 10^6 B per PRD §3) / `ops_per_sec`; `BenchRecord` (`schema: 1`, machine/build/method, `allocs_per_op`, `bytes_per_op`); `compare_records`/`format_comparison_table` (p95 Δ%, speedup `x`, `REGRESSION` > +5%, NEW/MISSING rows, single-object or array baseline JSON).
- `fixtures.rs`: SplitMix64 (seed-0 first output asserted = `0xE220A8397B1DCDAF`) + `rust_lines`, exact-size `sized_code`, `mixed_unicode` (CJK/4-byte emoji/combining/LF-CRLF), exact-size single-line `single_line_json`, `crlf_document`, `generate_typing_trace` (+ `TraceStep::apply`), `generate_sorted_positions`.
- `main.rs`: installs the counting allocator; `--self-test` (exact 4,096 B alloc/dealloc segment, fixture determinism, stats/JSON round-trip, comparison printout), `--compare <baseline.json> <current.json>`, `--help`; unknown args exit 2.

## Verification (all run with `~/.cargo/bin` on PATH; exit codes observed)
| Command | Result |
|---|---|
| `cargo fmt -p scode-bench` | exit 0 |
| `cargo test -p scode-bench` | 24 passed, 0 failed |
| `cargo clippy -p scode-bench --all-targets -- -D warnings` | exit 0 |
| `cargo run --release -p scode-bench -- --self-test` | exit 0, `self-test: PASS` |

Measured in self-test: `rust_lines(10k)` = 612,202 B (61.2 B/line; 1k/100k density also asserted in tests); Vec-growth realloc delta = 1; sample comparison p95 10.00 → 11.00 prints `+10.00%`, `0.91x`, `REGRESSION`. `--compare` also exercised end-to-end on generated single-object/array JSON files (exit 0).

Notes: cargo emits one manifest warning (`unused dependency scode-doc`, the scaffold dep left in place because the brief forbids relying on `scode-doc` yet and root `Cargo.toml` is out of scope); it does not fail clippy (exit 0). `BuildInfo.lto` is honestly `"unknown"` (a binary cannot introspect its build flags); `BenchRecord::from_ns_samples` converts ns → `ns`/`us`/`ms`/`s`. No commit/push made.