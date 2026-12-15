# W30 — `w30-fix-doc-proto`: measured D-O1/D-O2/D-O3 + anomaly, in `scode-doc`

| | |
|---|---|
| Status | complete. Box loaded (probe loadavg 9.75→11.51 before, 3.24→3.14 after): p50 cross-run comparisons are load-sensitive, alloc bytes/op are exact; mins quoted where they matter |
| Owner | `w30-fix-doc-proto` (orchestrator terminal t5g) |
| Last updated | 2026-12-15 |
| Depends on | `research/briefs/W30-fix-doc-proto.md`, `research/notes/w29-perf-doc-proto.md` (+ `research/probes/w29-perf-doc-proto/`) |

## Findings (fix → test → red quote on pre-fix code → before/after)

| row | fix file:line | test file:line | red assertion quoted (pre-fix) | before → after (probe, `--release`) | guards |
|---|---|---|---|---|---|
| D-O1 | `shadow.rs:1072` (skip prescan when either side > `diff_byte_cap`; cache hit kept, tier-2 recomputes into scratch) | `tests/w30_perf_regressions.rs:192` | `observe_scattered_10mb allocated 5300252 bytes over 5 observes (436 allocs): expected under 20000 bytes/op` | observe_scattered_10mb 1,060,164 B/op, p50 11.61 ms (min 5.59) → 11,524 B/op, p50 3.34 ms (min 2.68); ≤20,000 bound met | `docsync_props` 14 ok; fuzz below; rev/mirror asserts in test |
| D-O2 | `shadow.rs:280` `rope_text`, used `:621` + `:819`; presized loop `:288` | `tests/w30_perf_regressions.rs:225`, `:265` | `ShadowDoc::text() on 10 MiB allocated 48758976 bytes over 3 calls (48 allocs): expected at most 10500000 bytes/op`; `slice_byte 64 KiB allocated 1516800 bytes over 20 calls (180 allocs): expected at most 66000 bytes/op` | `text()` 16,253,000 B/op p50 3.05 ms → 10,485,792 B/op p50 1.00 ms (= cand bytes); `slice_byte` 75,840 B/op 2.92 µs → 64,064 B/op 2.02 µs (= cand) | byte-identical text asserted in both tests (doc + snapshot) |
| D-O3 | `coords.rs:264` (ASCII identity + 32 B SWAR block consume, exact error messages) | `tests/w30_perf_regressions.rs:292` (differential), `:348` (timing) | `utf16_to_byte_in_str unicode-at-end 256 KiB took 151.6 us/op vs naive per-char walk 197.0 us/op (min of 25 batches of 20): expected at most 55% of the naive walk` (release; debug 5,171.7 vs 4,988.2) | unicode-at-end p50 537 µs/min 286 µs → 55.3 µs/min 53.4 µs (= cand); ascii-near-end min 263 µs → 2.56 µs; differential 12,722 cases 0 mismatches (probe `CHECK` + new naive-oracle test) | `coord_roundtrip_props` in `docsync_props`; error code+message asserted per case |
| D-anomaly | `diff.rs:502` + `:700` (peek now also requires `bytes[pos+1] == b'\n'`; `fill_line_starts_rope` already checked the byte) | `diff.rs:2030` (unit pin), `tests/w30_perf_regressions.rs:392` (public guard) | `assertion left == right failed: fill_line_starts_bytes mismatch for "a\r\rb\r" left: [0, 3, 5] right: [0, 2, 3, 5]` | fix changes diff output: CR-corpus 35 cases, 6 edit-hashes differ post-fix, all reconstruct both sides; case 0 replaced bytes 77 → 5, case 7 edits 5 → 9 (replaced 5 both) — so fixed per brief rule, not just documented | public CR-only tier-2 guard passed before and after; `verify_whole` (`diff.rs:789`) unchanged |
| D1 (opt.) | not shipped — kept `shadow.rs:1113` | n/a | n/a | n/a | see Disagreements |

## Harness before/after (`observe_typing_large`, `--release`, 2 runs each)

| fixture | before p50 (ms) [load ~11.7→5.3] | after p50 (ms) [load ~3.3→5.8] | bytes/op |
|---|---|---|---|
| sized-code-1048576 | 0.0381 / 0.0399 | 0.0367 / 0.0387 | 275.2 = 275.2 |
| sized-code-10485760 | 0.8164 / 0.6658 | 1.0694 / 0.7015 | 275.2 = 275.2 |

No D-O1 gain is expected here: the typing trace reaches the Tier-1 fast path, never the fallback. The covering measurement is the probe's `observe_scattered_10mb` above (bytes 1,060,164 → 11,524).

## Fuzz numbers

Text-oracle differential fuzz (cache binary, `--release`, 65 s, caps {64, 1024, 4096, 256 KiB}, alphabet incl. `\r\r`): **345,827 cases, 0 failures** (tier1 310,600 / tier2 6,496 / tier3 28,731); each case asserts byte+UTF-16 reconstruction, `observe` mirror == editor, `!pending`, `editor_len_utf16 == mirror_len_utf16`, revision exactly +1. `docsync_props` green before (14) and after (14 in crate run).

## Workspace totals

- `cargo test -p scode-doc -p scode-proto --all-targets`: 140 passed / 0 failed (doc 80 = 37+8+15+14+6, proto 60); identical with `-- --include-ignored` (no ignored tests in these crates).
- `cargo test --workspace --no-fail-fast`: **686 passed / 0 failed / 5 ignored** = 679 at HEAD `c19c295` + 7 new (6 integration + 1 unit). Clippy `--workspace --all-targets -D warnings` exit 0; `cargo fmt --all -- --check` exit 0.
- Probes: W29 probe copied to `$HOME/cache/w30-probe/` (path deps repointed to this worktree), before/after stdout in `$HOME/cache/w30-probe-{before,after}.txt`; CR-corpus in `$HOME/cache/w30-crcorpus-{before,after}.txt`.

## For the owner

1. `docs/prd/040-editor-substrate.md` §8, add: "Scattered-fallback `observe()` ≤5 ms p95 at 10 MB, same gate as `diff_10mb`; no line-start prescan above `diff_byte_cap`." (Measured: 11,524 B/op, p50 3.34 ms at load 3.24; p95 claim still needs the reference-hardware run.)
2. Tier-2 segmentation, accept as fixed: "Tier-2 line segmentation uses coords semantics: only `\r\n` merges; `\r\r` is two breaks (fixes coarser edits on CR-only text; replaced bytes 77 → 5 on the corpus case)."
3. D1 decision: keep the post-apply `rope_equals_str` net (see Disagreements), or drop it for −0.65…0.95 ms @10 MiB (`rope_equals_str_10mb` probe component) accepting that tier-1-inside-diff and the rope mutation itself go unverified on this path.
4. D2 (`line_text` single-alloc, W29) was not in W30 scope; still deferred, alloc-only claim.

## Disagreements, with evidence

- **D1 kept, not dropped.** Tier `verify_whole` does not imply the post-apply check for the fallback path: the diff engine's tier-1 branch (`diff.rs:1787`) returns via `finish_result` with no `verify_whole` call, and `verify_whole` validates the edit list against old/new byte slices, not the mutated rope produced by `apply_byte_edits_to_rope`. The brief's condition ("only if … already implies it") is not met.
- **Workspace HEAD total is 679, not the brief's 660** (660 was the `f5c9dbf` summary figure; this branch `c19c295` includes later merges). 686 = 679 + 7 new, 0 failed, 5 ignored unchanged.
- **Timing-test form changed mid-wave.** An absolute debug bound (900 µs) miscalibrated (pre-fix debug 5,424.8 µs, post-fix debug 2,061.6 µs). Final form asserts ≤55% of an in-process naive per-char walk (scale-invariant) plus the brief's absolute ≤90 µs in release only; red re-verified on pre-fix `coords.rs` for the final form (quotes above). Release absolute bound also held post-fix (probe p50 55.3 µs).
- **`CARGO_BUILD_JOBS=4`** used per dispatch instruction, overriding the brief's 5. N1–N7 untouched.