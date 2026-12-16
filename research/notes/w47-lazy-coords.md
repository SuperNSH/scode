# W47 — `w47-lazy-coords`: lazy, edit-local `DocCoords`

| | |
|---|---|
| Status | DONE |
| Owner | w47-lazy-coords agent (orchestrator t5g) |
| Last updated | 2026-12-16 |
| Depends on | `research/briefs/W47-lazy-coords.md`, `research/notes/w43-shared-doc-app.md`, `crates/scode-doc/src/coords.rs`, `crates/scode-lsp/src/sync.rs` |

## Design (items 1-2)

- `DocCoords::from_rope` is O(1) (`crates/scode-doc/src/coords.rs:2247`): struct at `:2221` holds rope + ASCII flag (ropey O(1) aggregates); exotic count and line-start table are `OnceLock`s materialized only on demand via `exotic_breaks()` / `line_starts()`.
- Line index from ropey: `line_of_byte` (`:2383`) uses one `chunk_at_byte` walk + SIMD break counting in the chunk prefix; per-line info (start/bound byte, start/length UTF-16) cached in the shared `LineCacheState` (`line_info_cached:2435`), plus a one-entry line memo (`memo_line_info:2413`, `store_memo:2424`). Cache misses counted by `line_cache_computations` (`:2767`).
- Exotic guard: runtime probe `ropey_counts_exotic_breaks` (`:2173`) builds a one-char rope; the eager table is used only when this build counts exotic breaks AND the text has them. Workspace builds ropey with `cr_lines` only (root `Cargo.toml:37`), so the ropey path is exact there.
- `apply_edit` (`:2644`) adopts the new rope as-is: drops touched-line entries (including the preceding line, for CRLF merge/split at edit boundaries), adjusts later entries by the edit's byte/UTF-16 delta, epoch-bumps when the total line count changes or several edits land at once, and carries a known exotic count forward from edited slices only. Endpoint conversion inside `apply_edit` uses tree walks, never the block index.
- Global byte<->UTF-16: ASCII O(1); non-ASCII via the existing per-snapshot `Utf16Index` (`byte_to_utf16_rope:2357`), built lazily once per snapshot lineage. Line structure stays lazy for every encoding.
- `DocumentSync::did_change` uses `apply_edit` on both paths (`crates/scode-lsp/src/sync.rs:342` gated, `:406` main); no `from_rope` remains on the delta path.

## Red run (before the fix)

Probe `w47_did_change_10mib_touches_few_lines_and_allocs_little` (`crates/scode-lsp/tests/w30_regressions.rs:251`) against pre-fix code: allocs=11, bytes=4,200,732 (bounds 32 / 65,536) — FAILED as designed; the count bound alone passed because `Vec` growth is reallocs. Bench baseline in the table below.

## Proof (item 3)

- Differential vs the eager `_with` table functions (`assert_coords_match_eager:3351`): proptest 20,000 cases (`lazy_coords_match_eager_random_text:3539`, CJK/emoji/CRLF/CR-only/exotic/4-byte at all offsets plus batches) PASS; 2,000 random `apply_edit` sequences (`:3566`, full comparison per step) PASS; fixed corpus PASS. Batch errors compare by code + output prefix (the eager ForwardCursor message already differs between its ASCII and non-ASCII paths); single conversions compare code + message.
- Probe after: allocs=10, bytes=6,320, line_computations=1 on a 10 MiB `did_change`.
- LSP text-oracle fuzz: `PROPTEST_CASES=12000000 cargo test --release -p scode-lsp --lib c1_multi_edit_text_oracle` — 180.95 s, 0 failures. W10 concurrent `f3_concurrent_starts_spawn_once` green in the suites below.
- `cargo test -p scode-doc -p scode-lsp --all-targets`: 216 passed / 0 failed. `-- --ignored`: real_server 1 passed (see flakes). `cargo clippy --workspace --all-targets -- -D warnings` clean; `cargo fmt --all -- --check` clean.
- `cargo test --workspace --no-fail-fast`: 826 passed / 1 failed / 6 ignored — the one failure is the documented `w18_m2` watcher load flake (passes isolated in 0.98 s; the earlier full run on this tree was 827 / 0).

## Bench (item 4)

Method: `cargo run --release -p scode-bench -- --scenario typing_replay_shared --scenario typing_replay --scenario coords_batch_5k --scenario lsp_client_overhead --scenario lsp_diagnostics_5k`. Loadavg baseline 1.36/0.74/1.43, after 1.02/2.29/2.47. CPU = `cpu_ms_per_1000_edits` from the harness records.

| Fixture (shared, r0) | CPU ms/1000 edits before -> after | Bytes/op before -> after |
|---|---|---|
| 128 KiB/64 B | 75.0 -> 62.0 | 31,801 -> 16,155 |
| 1 MiB/64 B | 226.5 -> 55.2 | 148,556 -> 17,431 |
| 10 MiB/64 B | 1976.7 -> 57.1 | 2,116,690 -> 19,489 |
| 10 MiB/1024 B | 825.7 -> 56.6 | 150,614 -> 19,489 |
| 10 MiB single line | 750.5 -> 55.1 | 19,571 -> 19,510 |

Mid/last rows behave identically (10 MiB/64 B: 1887->58 and 1996->59). Echo pair at 10 MiB/64 B r0 unchanged: 1622 -> 1603 ms, p50 3.197 -> 3.191 ms (echo path untouched). Harness rows: `coords_batch_5k` p50 0.0161 -> 0.0164 ms, `lsp_client_overhead` 0.00053 -> 0.00055 ms, `lsp_diagnostics_5k` p50 3.05 -> 3.46 ms (wall time under higher load; conversion-level parity measured at ~65 ns vs ~70 ns per conversion in a throwaway release probe, since deleted).

## Floors

- Complexity probe: 10 allocs / 6,320 bytes / 1 line computation per `did_change` on a 10 MiB doc (bounds 32 / 65,536 / 64); pre-fix it scanned all lines and moved 4,200,732 allocator bytes.
- 128 KiB shared floor: 75 -> 62 ms CPU/1000 edits; the shared path is now size-flat at ~55-62 ms at every fixture size (was 75 at 128 KiB scaling to 1977 at 10 MiB).

## For the owner

- `lsp_diagnostics_5k` wall p50 is +13% under roughly double the load; recheck on a quiet machine if that row is gated strictly. Conversion costs measured at parity.
- Non-ASCII typing rebuilds the per-snapshot block index once per lineage on first use (pre-existing `Utf16Index` behavior); bench/probe fixtures are ASCII, where the index is never built. Line structure is lazy for all encodings.
- Two load flakes observed and isolated-verified: `w18_m2` watcher regression test, and real_server first-diagnostics window at loadavg ~5.9 (passes at load 3.8 in 1.51 s, within its 3 s budget).
- The exotic-break fallback for a hypothetical `unicode_lines`-unified build is runtime-detected but not exercised by workspace features; exotic texts are differentially covered under `cr_lines`.
