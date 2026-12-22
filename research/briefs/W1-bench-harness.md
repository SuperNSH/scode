# Brief W1-bench-harness — Perf Harness v0 for the root core in `crates/scode-bench`

Repository: `/home/thragg/nsh/scode` (branch `feat/root-core`).
Scope: **ONLY `crates/scode-bench/`** (src, tests, Cargo.toml of that crate only — the `scode-doc` dependency is now real). Do NOT touch root `Cargo.toml`, `crates/scode-proto/`, `crates/scode-doc/`, `docs/`, `specs/`, or git state.

## Required reading
- `AGENTS.md`, `docs/prd/100-performance.md` (§2–§7 + §10 trace vocabulary), `benchmarks/README.md`
- `research/notes/W1-bench-fixtures.md` (what already exists: `alloc_tracker.rs`, `stats.rs`, `fixtures.rs`, `main.rs` with `--self-test` / `--compare`)
- `research/notes/W1-doc.md` and `crates/scode-doc/src/lib.rs` (public API of the root core)
- `crates/scode-doc/benches/doc_bench.rs` (what Divan already covers — do not duplicate; the harness measures **scenarios with p50/p95/p99 + allocs**, Divan measures medians)

## Goal
Turn `scode-bench` into the scenario harness described in `docs/prd/100-performance.md` §4 layer 4 (minus the app/UI parts, which do not exist yet):

1. `crates/scode-bench/src/scenarios.rs` — scenario runner producing `BenchRecord`s for the root core:
   - `observe_typing_10k_lines`: `rust_lines(10_000)` fixture, replay `generate_typing_trace` (≥ 300 steps) through `ShadowDoc::observe`; metric `observe_to_delta_ms` per step (p50/p95/p99 over all steps, ≥ 30 runs).
   - `observe_typing_large`: same at 1 MB and 10 MB (`sized_code`), metric per step.
   - `diff_256kb_scattered` (metric `diff_ms`, gate ≤ 5 ms p95 per `tasks/M1.md` M1-03), `diff_10mb` (≤ 5 ms p95 per `docs/prd/040-editor-substrate.md` §8), `diff_single_line_5mb`.
   - `coords_batch_5k`: 5,000 sorted byte offsets → `LineCol` on the 10k-line fixture; metric `coords_batch_ms`.
   - `apply_local_echo_reconcile`: 1,000 `apply_local` + matching `observe` pairs on 256 KiB; metric per pair; must report `DocMetrics::echo_hits` == 1,000 (assert).
   - `snapshot_10mb`: `snapshot()` cost and memory (bytes/op via the counting allocator).
   - Each scenario: warmup, ≥ 30 timed samples (or all trace steps), outliers reported (never dropped), `allocs_per_op` / `bytes_per_op` from `AllocGuard`, and an honest `BuildInfo` (`debug_assertions`, `opt_level`, `lto = "unknown"` unless detected via `cfg!`).
2. `crates/scode-bench/src/audit.rs` — self-audit of the core against the budgets:
   - `AuditRow { scenario, metric, p50, p95, p99, budget_p95: Option<f64>, verdict: Pass|Fail|NoBudget }` and a printed table; exit code 1 from `main` if any `Fail`.
   - Budgets from the PRD: diff ≤ 5 ms p95 @ 256 KB and @ 10 MB; observe → mirror delta ≤ 2 ms @ ≤ 256 KB (`docs/prd/030-architecture.md` §5); LSP didChange enqueue is out of scope.
3. `crates/scode-bench/src/main.rs` — add CLI modes: `--scenario <name>` (repeatable), `--all`, `--audit`, `--json <out.json>` (schema-1 `BenchRecord` array), `--compare <baseline.json>` (existing), `--self-test` (existing, keep passing).
4. Tests: every scenario runs with a tiny fixture under `cargo test -p scode-bench` (fast), the audit verdict logic is unit-tested with synthetic samples (Pass/Fail/NoBudget), JSON output round-trips through `compare_records`.

## Verification (must ALL pass before reporting)
```sh
cargo fmt -p scode-bench
cargo test -p scode-bench
cargo clippy -p scode-bench --all-targets -- -D warnings
cargo run --release -p scode-bench -- --self-test
cargo run --release -p scode-bench -- --all --audit --json target/bench-root-core.json
cat target/bench-root-core.json | head -n 40
```

Write a concise report (≤ 50 lines) to `research/notes/W1-bench-harness.md`: the audit table exactly as printed (p50/p95/p99 per scenario with verdicts), allocs/op for the hot scenarios, and any budget that fails.
Do NOT start subagents. Do NOT commit or push.
