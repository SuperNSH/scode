# W2-coords — coords.rs fix & turbo-optimization report
| | |
|---|---|
| Status | Done (2 of 4 perf targets missed — see table; correctness targets all met) |
| Owner | W2-coords agent |
| Last updated | 2026-12-14 |
| Depends on | `research/briefs/W2-coords.md`; W1-doc-review Finding 7 + Opts 2/3/8; W1-bench-harness |

## Changes (only `crates/scode-doc/src/coords.rs` + tests)
- **Finding 7**: every entry point (`byte_to_utf16`, `utf16_to_byte`, `byte_to_line_col`,
  `line_col_to_byte`, all `*_with`/`validate_*`) ignores caller `is_ascii`, verifies
  `rope_is_ascii(rope)` O(1) internally. Stale `true` on Unicode: exact offsets, errors on
  mid-char/surrogate splits. All signatures preserved.
- **memchr scan** (`scan_*`, `line_starts_*`, `detect_eol_*`): one-shot `memchr2` loops with
  `pending_cr` across chunks; exotics via `memchr2(0x0B,0x0C)` + non-ASCII-only
  `memchr2(0xC2,0xE2)` sequences. One-shot beat `memchr2_iter` by measurement in this crate
  (0x0B/0x0C count @1 MiB: 29 µs vs 1.35 ms iterator codegen).
- **SWAR UTF-16**: `utf16_len = len - continuations + 4-byte leads`; 32 B blocks of 8 B SWAR
  lane accumulation (`as_chunks::<32>/<8>`); ASCII via `bytes.is_ascii()`.
- **ASCII paths**: singles = one bounds compare (zero tree walks); batches validate last
  offset once (per-item fallback preserves out-on-error), galloping cursor over `line_starts`;
  Unicode batches = chunk-wise SWAR forward cursor (was char-by-char).
- **Rope-native `pub(crate)` helpers**: `byte_to_line_col_rope`, `line_col_to_byte_rope`,
  `utf16_to_line_col_rope`, `line_col_to_utf16_rope`, `byte_to_line_col_byte_rope`,
  `line_col_byte_to_byte_rope`, `batch_byte_to_line_col_rope` (ASCII dense single memchr pass,
  sparse ropey per-item), `batch_line_col_to_byte_rope`, `count_exotic_breaks_slice`.
  Unicode singles: one `chunk_at_*` walk + SWAR prefix counting.

## Numbers (this VM; before = W1 notes, local pre-change in parentheses)
| Metric | Before | After | Target | Verdict |
|---|---|---|---|---|
| `coords_batch_5k` p95 | 0.8625 ms (0.838) | 0.036–0.057 ms, 0 allocs | ≤0.08 ms | **PASS** |
| Divan `batch_5k` | 781.5 µs (1052) | 14.6 µs | — | ~53× |
| Divan `coords_utf16_ascii` | 24.53 µs (43.4) | 5.1 µs | ≤4 µs | **MISS** ~28% over |
| Divan `coords_utf16_unicode` | 588.6 µs (710) | 442 µs | ≤150 µs | **MISS** 2.9× over |
| `line_starts_for_rope`/`scan_rope` @1 MiB | ~1.25 ms | 0.194 / 0.230 ms | ≤0.20 ms | PASS / borderline MISS |

Method: brief's commands; harness in private `CARGO_TARGET_DIR` (shared dir was clobbered by
parallel worktrees' `scode-bench` binaries showing baseline timings). Scan: release-test
`Instant`, 100 iters @1 MiB. VM load variance ±30% (Divan ranges: ascii 5.1–9, unicode 442–610 µs).

## Verification
- `cargo test -p scode-doc`: 39 passed (25 lib incl. 6 new unit, 6 new `coords_edge_cases.rs`,
  8 docsync props); `cargo clippy --all-targets -- -D warnings` clean; fmt clean.
- `*_rope` exhaustive vs `*_with` (all byte/UTF-16/line-col inputs incl. mid-CRLF, trailing
  breaks, empty, OOB/splits; `exotic_breaks == 0`) in `coords.rs` unit tests — `pub(crate)`
  is unreachable from integration tests, which instead check the public API against a naive
  model, scan/EOL vs naive, stale-flag regression, and batch sorted/unsorted/error semantics.
- Misses are real here: ASCII ≈10 ns/op under Divan overhead; Unicode singles still pay
  2 ropey tree walks + prefix counting — the remaining gap needs a chunk UTF-16 aggregate
  API that ropey does not expose.