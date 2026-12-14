# Root core — wave summary (W1–W3)

| | |
|---|---|
| Status | W3 complete; all budgeted scenarios PASS on the PRD's shared-VM audit; `diff_10mb` straddles its budget (see §3) |
| Owner | pi orchestrator (t5g); opencode muse-ember workers |
| Last updated | 2026-12-14 |
| Depends on | `W1-*`, `W2-*`, `W3-*` notes; `benchmarks/results/local/{baseline-v0,wave2,wave3}.json` (gitignored) |

## 1. What exists (branch `feat/root-core`, crate graph per `docs/project-structure.md` §3)

- `scode-proto`: ids, ranges, `TextEdit`/`ByteEdit`/`DocDelta`, 11-code `ScodeError`, config schema. Leaf (serde/smallvec/thiserror only).
- `scode-doc`: ropey 1.6.1 mirror (`ShadowDoc`, DocSync.tla actions), 3-tier diff (Tier-1 prefix/suffix; Tier-2 bounded Myers over scratch, imara Histogram fallback; Tier-3 gear-hash CDC + imara on chunk tokens), UTF-16/byte/line coords with a lazy 32 B-block UTF-16 index, 4-lane `FastHasher64`. Every tier ends in zero-alloc streaming `verify_whole` with single-edit fallback: reconstruction is unconditional.
- `scode-bench`: counting allocator, nearest-rank stats, schema-1 `BenchRecord`, `--scenario/--all/--audit/--json/--compare`, deterministic fixtures.
- Rules held: `#![forbid(unsafe_code)]` + `#![deny(missing_docs)]` everywhere; no tokio/tree-sitter/nsh/serde_json in core normal deps (verified `cargo tree -e normal`).

## 2. Numbers (p95, scode-bench release, this 6-vCPU VM; W1 baseline → W3)

| Scenario | Budget p95 | W1 | W3 | Speedup |
|---|---:|---:|---:|---:|
| observe_typing_10k_lines | 2.00 | 1.77 | 0.027 | 65× |
| observe_typing_large 1 MiB | — | 2.35 | 0.052 | 45× |
| observe_typing_large 10 MiB | — | 32.31 | 1.46 | 22× |
| diff_256kb_scattered | 5.00 | 2.34 | 0.40 (1.1 KB/op, was 683 KB) | 5.8× |
| diff_10mb | 5.00 | 63.36 | 3.9–5.2 (A/B range) | ~13× |
| diff_single_line_5mb | — | 37.36 | 2.29 | 16× |
| coords_batch_5k | — | 0.86 | 0.05 (0 allocs) | 17× |
| apply_local_echo_reconcile | — | 0.66 | 0.011 | 58× |
| snapshot_10mb | — | 0.02 | 0.0001 (0 B/op) | 177× |

Divan: `coords_utf16_unicode` 589 → 121 µs; `coords_utf16_ascii` 24.5 → 5.6 µs; `snapshot_clone` 473 → 22 ns.

## 3. Honest caveats

- `diff_10mb` p50 is ~3.6–4.0 ms but p95 on this shared VM ranges 3.9–9.3 ms depending on neighbours (interleaved A/B of the last commit: 4.25–5.11 before vs 3.87–5.22 after — cost-neutral). The PRD's own noise policy (`100-performance.md` §5) says wall-clock gates run on dedicated hardware; this needs that run before a PASS is claimed for release. Remaining Tier-3 cost is the gear scan itself (~0.35 ns/B); it is memory-bandwidth bound, not algorithmic.
- `coords_utf16_ascii` 5.6 µs vs the 4 µs W2 target: at the Divan harness floor (269 iterations × 2 conversions ≈ 10 ns/op, which is two loads + a compare). Not worth chasing.
- Known flake: `scode-bench` `json_array_round_trips_through_compare_records` writes under `/tmp` (92% full tmpfs here) and failed once in ~20 runs; unrelated to the core.
- Spec deviation (documented, pinned by test): `observe_pending` accepts shrink and equal-length reports (real editors do both), so growth-only `MirrorNotAhead` from `DocSync.tla` is not asserted; the enforced form is `!pending ⇒ mirror == editor` + `SendWasSynced`. `DocSync.tla` should be amended (spec work, owner decision).

## 4. Correctness evidence

- 173 unit/integration/property tests green; clippy `-D warnings` clean.
- Differential fuzz, byte + UTF-16 reconstruction, every tier forced via `diff_byte_cap` ∈ {64, 1024, 4096, 256 KiB}: W3-review 84,460 cases (0 fail); CDC follow-up 21,949 cases on a mid-char-boundary-heavy alphabet (0 fail); bogus line-start tables 12,133 (0 panics).
- W1 review findings F1–F7: all CLOSED in merged code (W3-review table). CDC chunk bound: regression test fails on pre-fix code (65,568 B chunk), passes after.

## 5. Is there more to take? (the stop condition)

Ranked by remaining headroom, with my honest read:

1. **Tier-3 gear scan** (`diff_10mb`): the only scenario near a budget. The scan is ~1 GB/s-class; a SIMD-by-8 lane version is possible in safe Rust (SWAR over `u64` words like `utf16_len`) for maybe 1.5–2×, which would put p95 comfortably under 5 ms. Worth doing **only if** the dedicated-machine run confirms the miss.
2. **Tier-2 on 256 KiB scattered** (0.40 ms, 1.1 KB/op): now ~70% Myers over line tokens. Fine.
3. **`observe` at 10 MiB** (1.46 ms): Tier-1 memcmp of prefix+suffix over 10 MB ≈ 1.2 ms is the floor for "find the first/last differing byte in 10 MB" without an edit-delta event from the Editor. The PRD's own answer to this is the upstream delta patch (ADR-0002), not more Rust.
4. Everything else is ≤ 0.05 ms with 0–4 allocs/op: at the floor of what the data structure permits.

So: one more real optimization (gear SWAR) is available, gated on a clean-machine number. Beyond that, the remaining items are at algorithmic floors or need the upstream Editor change the PRD already asks for.
