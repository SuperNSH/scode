# W4-gear-swar — report

| Status | Done — `opt/w4-gear-swar` (not pushed); scode-bench audit PASS |
| Owner | W4 agent |
| Last updated | 2026-12-14 |
| Depends on | `research/notes/W2-hash-diff.md`; `W3-review.md`; `ROOT-CORE-SUMMARY.md` S5 |

## What changed (only `crates/scode-doc/src/diff.rs`)
- New private `CdcChunkHasher`: SWAR fold (4 words xor-rotated 17/34/51) + 1 mix/block into 4 rotating scalar lanes; 32B tail like `FastHasher64`; finish mixes a zero-padded tail block through `FastHasher64` (once per chunk).
- `feed()` fast path: cut-free 128B runs hashed with lanes in locals (loaded/flushed per run); gear tested once per super from its last word (`gear_low6_from_word`); hard-bound super count hoisted. Cut-containing/misaligned runs use the unchanged per-block path. Chunk boundaries unchanged; chunk hash values changed (internal only).
- Gear pair table kept (see rejected). No Tier-1/2, `verify_whole`, or public signature changes.

## Profile (scratch crate `$HOME/cache/w4-profile`; interleaved rounds, ms median/min)

| Stage | median | min |
|---|---|---|
| full diff (public, replica binary) | 2.90-3.55 | 2.22-2.96 |
| Tier-1 prefix+suffix | 0.33 | 0.18 |
| CDC tokenize both (old+new) | 1.67 | 1.40 |
| intern chunks | 0.04 | 0.03 |
| imara Myers | 0.015 | 0.012 |
| hunk trim | 0.017 | 0.012 |
| verify_whole | 0.81 | 0.50 |

Tokenize split: old (rope feed) 0.85-0.98 vs new (slice) 0.58-0.65. Hashing slice-only: full4 1.06, super4 0.45, every2 0.57. Scanner variants: Hash4/block 1.67, Fold1 1.49, buffered-super 2.45+, final run-loop+locals 1.11/0.87. Gear micro: pair 0.27, single-256 0.37, u32-pair 0.84+.
## Equivalence
- Gear: 0 mismatches / 5,000,069 positions vs full u64 rolling (profile and committed unit test, >=5M).
- Boundaries+hashes: optimized vs reference per-block scanner identical on fixture and 200 random texts + structured extremes (committed test; profile Run2 also 200/200).
- Fixture token collisions: fold/super hashes 0 false merges; every2 = 2, every4 = 3 (rejected). Bench bytes/op unchanged (31642) => same edits, no verify fallback.

## Numbers (scode-bench release, this box; p50 ms)

| Run | before | after |
|---|---|---|
| initial/final x3 | 3.58 / 3.61 / 3.71 | 2.99 / 3.03 / 3.12 |
| interleaved A/B x3 (paired) | 3.48 / 3.45 / 3.62 | 2.96 / 2.99 / 2.70 |

Means: initial->final -16%; interleaved paired -13%..-26% (mean -18%); Divan `diff_block_mode` 10MiB median 3.749 -> 2.908 ms (-22%, single baseline run). Adjacent-run p50 noise here is ~+/-0.3ms, so the >=20% p50 gate sits inside scode-bench noise; paired range is the honest estimate. p95 is the clear win: max after p95 = 3.74ms (every after run < 3.8) vs before max 5.65ms; audit PASS (budget 5.0).
`diff_single_line_5mb`: interleaved before p50 1.20/1.66/1.38 vs after 1.42/1.51/1.06 — no regression (means 1.41 -> 1.33).

## Rejected (measured)
- 256-entry single gear table and u32 pair loads: slower than u64 pair loads (profile above).
- Hashing every 2nd/4th block: 2-3 false chunk merges on fixture (missed edits -> verify fallback).
- Buffered 128B hasher in per-block scanner; array-lane Fold2; rotating-lane Fold4 per-block: all slower than Hash4 per-block (copies / lane spills).
- No-rotate fold, multiply-free mix, copy-old-mid-to-contiguous (copy 0.59-0.79ms > saving): no reliable gain / weaker hash — reverted.
- 64B/7-bit evaluation: changes boundaries, no end-to-end need shown.

## Verification
- `cargo fmt -p scode-doc` clean; `cargo test --workspace` all pass (177 tests; scode-doc lib 36 incl. 3 new equivalence tests + bounded-mid-char test); clippy `--workspace --all-targets -D warnings` clean.
- Audit command exit 0: `diff_10mb` p50 2.99 p95 3.60 PASS; `diff_256kb_scattered` p95 0.29 PASS.
- Private target `$HOME/cache/w4-target` throughout; scratch profiler under `$HOME/cache/w4-profile` (outside repo).