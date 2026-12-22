# W1-bench-harness — report

| | |
|---|---|
| Status | Done — harness complete; `diff_10mb` budget FAILs (below); not committed |
| Owner | W1 agent |
| Last updated | 2026-12-14 |
| Depends on | PRD 100 §2–§7+§10; `benchmarks/README.md`; W1-bench-fixtures / W1-doc notes |

Delivered (only `crates/scode-bench/`): `src/scenarios.rs` (8 canonical scenarios, 9 records), `src/audit.rs` (budgets/verdicts/table, exit 1 on FAIL), CLI `--scenario` (repeatable) / `--all` / `--audit` / `--json` / `--compare` in `src/main.rs`; `BuildInfo` gains cfg `debug_assertions` + build.rs `opt_level` (`lto` stays `"unknown"`).
Method: warmup untimed; ≥30 timed samples per metric (typing = 320 trace steps, echo = 1,000 pairs at 256 KiB with `echo_hits` asserted); outliers retained in `samples`, never dropped; allocs timed-only via `AllocGuard`.
Verification: `cargo fmt -p scode-bench` clean; `cargo test -p scode-bench` 44 passed; clippy `-D warnings` clean; release `--self-test` PASS; `--all --audit --json target/bench-root-core.json` exit 1 solely from the FAIL row (JSON written first).

## Audit table (exactly as printed)

```
Scenario                     Fixture                        Metric                        p50        p95        p99 Budget p95  Verdict
---------------------------- ------------------------------ ---------------------- ---------- ---------- ---------- ----------  ---------
observe_typing_10k_lines     rust-lines-10000               observe_to_delta_ms        1.1921     1.7662     1.9908       2.00  PASS
observe_typing_large         sized-code-1048576-bytes       observe_to_delta_ms        1.8514     2.3500     2.7481          -  NO-BUDGET
observe_typing_large         sized-code-10485760-bytes      observe_to_delta_ms       22.0249    32.3133    35.5364          -  NO-BUDGET
diff_256kb_scattered         sized-code-262144-bytes        diff_ms                    1.5059     2.3359     3.7442       5.00  PASS
diff_10mb                    sized-code-10485760-bytes      diff_ms                   54.8593    63.3558    83.0567       5.00  FAIL
diff_single_line_5mb         single-line-json-5242880-bytes diff_ms                   22.9666    37.3590    38.0055          -  NO-BUDGET
coords_batch_5k              rust-lines-10000-coords-5000   coords_batch_ms            0.7938     0.8625     0.8826          -  NO-BUDGET
apply_local_echo_reconcile   sized-code-262144-bytes        apply_local_echo_ms        0.4606     0.6632     0.7496          -  NO-BUDGET
snapshot_10mb                sized-code-10485760-bytes      snapshot_ms                0.0183     0.0231     0.0439          -  NO-BUDGET
```

## Allocations per op (timed ops only)

| Scenario (fixture) | allocs/op | bytes/op |
|---|---:|---:|
| observe_typing_10k_lines (rust-lines-10000) | 7.49 | 60431.7 |
| observe_typing_large (sized-code-1048576-bytes) | 7.49 | 120438.1 |
| observe_typing_large (sized-code-10485760-bytes) | 7.49 | 960527.7 |
| diff_256kb_scattered (sized-code-262144-bytes) | 5804.00 | 683089.0 |
| diff_10mb (sized-code-10485760-bytes) | 2350.50 | 10979892.0 |
| diff_single_line_5mb (single-line-json-5242880-bytes) | 393.00 | 252080.0 |
| coords_batch_5k (rust-lines-10000-coords-5000) | 0.00 | 0.0 |
| apply_local_echo_reconcile (sized-code-262144-bytes) | 7.00 | 33054.5 |
| snapshot_10mb (sized-code-10485760-bytes) | 1.00 | 694328.0 |

## Budget failures
- FAIL: `diff_10mb` p95 63.3558 ms vs 5.00 ms budget (12.7x over; PRD 040 §8). Corroborated: Divan `diff_block_mode` 10 MiB median 46.85 ms in a separate run — a core miss, not a harness artifact.
- PASS: `diff_256kb_scattered` and `observe_typing_10k_lines` (p95 ≤ 2.00 ms v0 gate; PRD 030 §5 budget is scoped to ≤256 KiB and the 10k fixture is 612,202 B, so treat that PASS as stricter-than-PRD). Large typing / single-line / coords / echo / snapshot: NO-BUDGET.
- Output: `target/bench-root-core.json` (`schema: 1` BenchRecord array, 9 records, raw samples included).
