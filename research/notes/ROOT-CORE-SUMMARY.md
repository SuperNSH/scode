# Root core — wave summary (W1–W3)

| | |
|---|---|
| Status | W4 complete; all budgeted scenarios PASS with margin (`diff_10mb` p95 3.2 ms vs 5.0). Remaining items are at data-structure floors or need the upstream Editor delta event (see §5) |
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
| observe_typing_large 10 MiB | — | 32.31 | 1.06 | 30× |
| diff_256kb_scattered | 5.00 | 2.34 | 0.40 (1.1 KB/op, was 683 KB) | 5.8× |
| diff_10mb | 5.00 | 63.36 | **3.22** (p50 2.96) | 20× |
| diff_single_line_5mb | — | 37.36 | 1.11 | 34× |
| coords_batch_5k | — | 0.86 | 0.05 (0 allocs) | 17× |
| apply_local_echo_reconcile | — | 0.66 | 0.011 | 58× |
| snapshot_10mb | — | 0.02 | 0.0001 (0 B/op) | 177× |

Divan: `coords_utf16_unicode` 589 → 121 µs; `coords_utf16_ascii` 24.5 → 5.6 µs; `snapshot_clone` 473 → 22 ns.

## 3. Honest caveats

- `diff_10mb`: W4's profile showed the gear predicate was only 0.16 ms of ~3.6; the chunk *hasher* (0.7 ms) and per-block scanner overhead were the real cost. A dedicated SWAR-fold chunk hasher with lanes held in registers over cut-free 128 B runs took p50 3.6 → 3.0 ms (paired A/B −18%, inside this box's ±0.3 ms adjacent-run noise) and p95 5.65 → 3.22 ms (decisive). Remaining Tier-3 cost is the ~1.2 ms memory-bandwidth prefix/suffix memcmp plus ~0.8 ms `verify_whole`, both floors for "find the differing bytes in 10 MB and prove the result". Still run on dedicated hardware before a release claim per PRD 100 §5.
- `coords_utf16_ascii` 5.6 µs vs the 4 µs W2 target: at the Divan harness floor (269 iterations × 2 conversions ≈ 10 ns/op, which is two loads + a compare). Not worth chasing.
- Known flake: `scode-bench` `json_array_round_trips_through_compare_records` writes under `/tmp` (92% full tmpfs here) and failed once in ~20 runs; unrelated to the core.
- Spec deviation (documented, pinned by test): `observe_pending` accepts shrink and equal-length reports (real editors do both), so growth-only `MirrorNotAhead` from `DocSync.tla` is not asserted; the enforced form is `!pending ⇒ mirror == editor` + `SendWasSynced`. `DocSync.tla` should be amended (spec work, owner decision).

## 4. Correctness evidence

- 173 unit/integration/property tests green; clippy `-D warnings` clean.
- Differential fuzz, byte + UTF-16 reconstruction, every tier forced via `diff_byte_cap` ∈ {64, 1024, 4096, 256 KiB}: W3-review 84,460 cases (0 fail); CDC follow-up 21,949 cases on a mid-char-boundary-heavy alphabet (0 fail); bogus line-start tables 12,133 (0 panics).
- W1 review findings F1–F7: all CLOSED in merged code (W3-review table). CDC chunk bound: regression test fails on pre-fix code (65,568 B chunk), passes after.

## 5. Is there more to take? (the stop condition)

Ranked by remaining headroom, with my honest read:

1. **Tier-3**: done in W4 (`research/notes/W4-gear-swar.md`). Rejected on measurement: hashing every 2nd/4th block (2–3 false chunk merges on the fixture → verify fallback), copying the old middle to contiguous memory (0.59–0.79 ms copy > saving), 64 B/7-bit evaluation (changes boundaries, no end-to-end gain). The scan is now bandwidth-bound.
2. **Tier-2 on 256 KiB scattered** (0.40 ms, 1.1 KB/op): now ~70% Myers over line tokens. Fine.
3. **`observe` at 10 MiB** (1.46 ms): Tier-1 memcmp of prefix+suffix over 10 MB ≈ 1.2 ms is the floor for "find the first/last differing byte in 10 MB" without an edit-delta event from the Editor. The PRD's own answer to this is the upstream delta patch (ADR-0002), not more Rust.
4. Everything else is ≤ 0.05 ms with 0–4 allocs/op: at the floor of what the data structure permits.

So: **no further algorithmic headroom found.** Every remaining microsecond is either a memory-bandwidth floor, a Divan harness floor, or the upstream Editor delta event (ADR-0002) the PRD already asks for. Final fuzz on the W4 scanner: 36,568 cases / 29,150 Tier-3, 0 failures.
