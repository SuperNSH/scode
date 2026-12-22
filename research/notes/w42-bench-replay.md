# W42 — `w42-bench-replay`: brief fixtures + core typing replay in `scode-bench`

| | |
|---|---|
| Status | complete. Box loaded (loadavg 3.7 at dedicated-run start, 5.4–6.7 during `--all`): p50/CPU ratios used, p95 read with care. Reproduce: `cargo run --release -p scode-bench -- --scenario typing_replay --json <out>` (fixtures auto-generated untimed into `$HOME/cache/w42-bench-fixtures/`, reused by size) |
| Owner | `w42-bench-replay` (orchestrator terminal t5g) |
| Last updated | 2026-12-16 |
| Depends on | `research/briefs/W42-bench-replay.md`, `research/supercode-optimizations-brief.md` §Reproducible fixtures, `docs/adr/0013-shared-editor-document.md`, `crates/scode-bench/src/{fixtures,scenarios,alloc_tracker,stats,audit}.rs` |

Method (verified in code): fixtures are the brief generator (`fixtures.rs: replay_fixture_bytes`): `edit-{size}-{width}.js` for (128 KiB,64), (1 MiB,64), (10 MiB,64), (10 MiB,1024), (10 MiB,10 MiB) plus `tabs/tab-000..099.js` (1 MiB, 64 B, tag at offset 20); exact size, last byte a space (tests). Per fixture, rows {0, rows/2, rows−1} at UTF-16 col 7 on both paths — delta: timed `apply_local(edits)` only; echo: timed whole-value clone + `observe(whole)` (the `document_edited` flatten+mirror); editor upkeep between segments untimed. Then one 1 MiB paste and one 8-byte same-length replacement per (fixture,row,path). Repeats: 500 insert/backspace pairs = 1,000 edits per pair record (2 warmup pairs untimed), paste/replace n=1, memcpy oracle (String clone, `black_box`d) n=30 per fixture.
Metrics: wall p50/p95 per pair (ms); CPU = `getrusage(RUSAGE_SELF)` user+sys summed around timed segments only, scaled to ms/1,000 edits; full-text B/rev = counting-allocator large bytes inside timed segments ÷ revisions, exact rule: `alloc` counts full size when size ≥1024 B and align ≤1 (the `String`/`Vec<u8>` layout proxy — layout carries no type), `realloc` counts growth only when new size ≥1024 B and align ≤1, shrink/dealloc 0; flatten/rev = `ShadowDoc` `observe_calls` delta ÷ revisions (`text()` calls inside timed segments: 0); peak RSS = process `VmHWM` at record time. New `BenchRecord` fields are serde-defaulted, so old baselines still load.

## Typing pairs (dedicated run, ms; CPU ms per 1,000 edits; RSS = process VmHWM)

| Fixture | Row | Path | p50/pair | p95/pair | CPU/1000 | B/rev | flat/rev | Peak RSS |
|---|---:|---|---:|---:|---:|---:|---:|---:|
| 128 KiB/64 | 0 | delta | 0.0016 | 0.0024 | 1.67 | 0 | 0 | 33.5 MB |
| 128 KiB/64 | 0 | echo | 0.0131 | 0.0170 | 7.86 | 131072 | 1 | 33.5 MB |
| 128 KiB/64 | 1024 | delta | 0.0016 | 0.0027 | 1.75 | 0 | 0 | — |
| 128 KiB/64 | 1024 | echo | 0.0137 | 0.0180 | 8.19 | 131072 | 1 | — |
| 128 KiB/64 | 2047 | delta | 0.0017 | 0.0018 | 1.76 | 0 | 0 | — |
| 128 KiB/64 | 2047 | echo | 0.0147 | 0.0186 | 8.49 | 131072 | 1 | — |
| 1 MiB/64 | 0 | delta | 0.0016 | 0.0018 | 1.71 | 0 | 0 | — |
| 1 MiB/64 | 0 | echo | 0.1216 | 0.1438 | 64.24 | 1048576 | 1 | — |
| 1 MiB/64 | 8192 | delta | 0.0018 | 0.0028 | 1.88 | 0 | 0 | — |
| 1 MiB/64 | 8192 | echo | 0.1276 | 0.1627 | 68.92 | 1048576 | 1 | — |
| 1 MiB/64 | 16383 | delta | 0.0019 | 0.0024 | 1.84 | 0 | 0 | — |
| 1 MiB/64 | 16383 | echo | 0.1315 | 0.1556 | 68.75 | 1048576 | 1 | — |
| 10 MiB/64 | 0 | delta | 0.0016 | 0.0026 | 1.81 | 0 | 0 | 73.6 MB |
| 10 MiB/64 | 0 | echo | 3.2178 | 4.1945 | 1668.17 | 10485760 | 1 | 73.6 MB |
| 10 MiB/64 | 81920 | delta | 0.0017 | 0.0018 | 1.66 | 0 | 0 | 73.8 MB |
| 10 MiB/64 | 81920 | echo | 3.1665 | 3.7589 | 1614.23 | 10485760 | 1 | 73.8 MB |
| 10 MiB/64 | 163839 | delta | 0.0019 | 0.0031 | 1.88 | 0 | 0 | 78.1 MB |
| 10 MiB/64 | 163839 | echo | 3.1546 | 3.7467 | 1603.91 | 10485760 | 1 | 78.1 MB |
| 10 MiB/1024 | 0/5120/10239 | delta | 0.0016–0.0018 | 0.0019–0.0026 | 1.74–1.78 | 0 | 0 | 87.1 MB |
| 10 MiB/1024 | 0/5120/10239 | echo | 3.0065–3.1883 | 3.4542–4.0456 | 1533.43–1644.79 | 10485760 | 1 | 87.1 MB |
| 10 MiB/10 MiB | 0 | delta | 0.0016 | 0.0022 | 1.68 | 0 | 0 | 87.1 MB |
| 10 MiB/10 MiB | 0 | echo | 3.3779 | 4.4195 | 1751.46 | 10485760 | 1 | 87.1 MB |

Paste (n=1): delta 0.43–1.92 ms, full-text 1048576 B/rev (rope-leaf growth for the inserted payload, 1165 allocs, 2237520 B/op); echo 0.65–4.44 ms, full-text = whole doc + 1 MiB payload (e.g. 12582912 B at 10 MiB). Same-length replace (n=1): delta 0.004–0.015 ms, 0 B/rev; echo 0.075–3.96 ms, whole-doc B/rev. Memcpy oracle p50: 128 KiB 0.0024 ms, 1 MiB 0.0245 ms, 10 MiB/64 0.3766 ms, 10 MiB/1024 0.4101 ms, 10 MiB single-line 0.6530 ms (n=30) — one echo edit at 10 MiB costs ≈4× one memcpy (≈1.6 ms CPU/edit: clone + prefix/suffix scans).

## Highest remaining cost, and who owns it

The echo path itself: at 10 MiB every accepted revision clones the whole value (10485760 B/rev, flatten 1/rev) and `observe` rescans it — 1604–1751 ms CPU per 1,000 edits vs 1.66–1.88 ms delta (≈900×), independent of row and line width. Owner: upstream `nsh-base` `EditorDocument`/`document_edited` bridge (ADR-0013) — no core change can remove a flatten that happens before `scode-doc`. Second: delta-path 1 MiB paste inserts chunk-by-chunk (1165 allocs/op, 2237520 B/op for a 1048576 B payload) — owner `scode-doc` `apply_byte_edits_to_rope`/ropey insertion, worth a follow-up probe; typing deltas are already at the floor (0 B/rev, ~1.7 µs CPU/edit incl. measurement overhead).

## Verification

`scode-bench` tests 54 passed (new: fixture sizes/last-byte/tabs/sha256 vectors, both-path sha-after-pairs = original and identical finals, flatten/full-text shapes, audit row). `--all --audit` prints 101 rows: the 18 pre-existing first (same budgets; `syntax_register_pack` FAIL p95 21.54 ms vs 5 and `syntax_reparse_1char_1k` FAIL p95 8.50 vs 8 under loadavg 6.67 — targeted rerun at 5.7: reparse PASS 7.65, register still FAIL p50 16.20 ms, so register is load-untrusted, not re-measured quiet), plus 83 `typing_replay` rows, all `NO-BUDGET` with the `full_text_B/rev` column and the ADR-0013 `0 B/rev` reference in the note (never a verdict). Exit 1 from those two pre-existing rows only. fmt clean; clippy clean for `scode-bench` (one pre-existing root-manifest `scode-app` unused-dep warning, outside scope). Workspace test once: 797 passed, 0 failed (790 + 7 new), exit 0.

## For the owner

1. Promote the ADR-0013 line to a gated budget once the shared document lands: echo today measures 10485760 B/rev + 1 flatten/rev at 10 MiB; the target printed in every new audit row is `0 B/rev`. — DECIDE when upstream patches start.
2. Re-measure `syntax_register_pack` on a quiet box before treating its FAIL as real (p50 16–18 ms at loadavg ≥5.4 vs 5 ms budget). — DECIDE
3. Probe chunked large-insert in `scode-doc` (1 MiB paste = 1165 allocs) as a possible follow-up; typing path needs nothing. — DECIDE