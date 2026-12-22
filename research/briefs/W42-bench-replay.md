# W42 — `w42-bench-replay`: the brief's replay fixture as a harness scenario (scode-bench only)

| | |
|---|---|
| Status | active |
| Owner | orchestrator (t5g) |
| Last updated | 2026-12-16 |
| Depends on | `research/supercode-optimizations-brief.md` (§"Reproducible fixtures and replay", §"Measurement plan"), `docs/adr/0013-shared-editor-document.md`, `crates/scode-bench/src/{main,scenarios,fixtures,audit,alloc_tracker}.rs`, `crates/scode-doc/src/shadow.rs` (`observe`, `apply_local`), `research/notes/w29-perf-doc-proto.md` |

## Goal
Add to `scode-bench` the brief's fixture set and a **core-level typing replay** so the mirror design (today's
`document_edited` whole-value echo + diff) has the numbers ADR-0013 will be judged against.

1. Fixtures (`fixtures.rs`): the brief's generator verbatim in spirit — `edit-{size}-{width}.js` for
   (128 KiB, 64 B), (1 MiB, 64 B), (10 MiB, 64 B), (10 MiB, 1024 B), (10 MiB, 10 MiB single line) and
   `tabs/tab-{000..099}.js` (1 MiB, 64 B, 3 distinct bytes at offset 20) — generated outside the timed region
   into the harness fixture dir, deterministic.
2. Scenario `typing_replay` (per fixture size): open a `ShadowDoc`; run 500 insert/backspace pairs at the
   first, middle and last row (UTF-16 column 7), on **both** paths the app uses today: (a) delta path
   `apply_local(edits)` and (b) echo path `observe(whole value)` (what `document_edited` does through the
   bridge); then a 1 MiB paste and a same-length replacement once each.
3. Metrics per (size, row, path): CPU time per 1 000 edits (`getrusage` user+sys of the process delta),
   p50/p95 per pair, **full-text bytes produced per accepted revision** (counting allocator: bytes of
   allocations ≥ 1 KiB of `String`/`Vec<u8>`-like growth during the pair — document the exact rule), flatten
   count per revision (count `observe`/`text()` calls), peak RSS. Oracle in the same run: `memcpy` of the doc.
4. Audit rows (`NO-BUDGET` today) with an extra column `full_text_B/rev`; the ADR-0013 line for the shared
   document will be "0" — print it as the reference in the row's note, not as a verdict.
5. Tests: the fixture generator matches the brief's assertions (sizes exact, last byte a space); the replay's
   final text equals the expected text (sha256 of the fixture after pairs returns to the original); both paths
   produce identical final text.

## Rules
Worktree `/home/thragg/nsh/scode-wt-w42-bench-replay` on `opt/w42-bench-replay`. Scope: `crates/scode-bench/**`,
`research/notes/w42-bench-replay.md`. No changes to cores. `--release`; `CARGO_TARGET_DIR=$HOME/cache/w42-bench-replay-target`,
`TMPDIR=$HOME/cache/tmp`, `CARGO_BUILD_JOBS=2` only when ≥ 3 GiB are available (siblings are building; wait 10 s
steps up to 10 min otherwise); never two cargo builds at once; no subagents; never `/tmp`. Verify: `cargo test
-p scode-bench`, `cargo run --release -p scode-bench -- --all --audit` still prints the 18 existing rows
unchanged plus the new ones, clippy/fmt clean, `cargo test --workspace` once (expect 790 + new, 0 failed).
Report `research/notes/w42-bench-replay.md` (≤ 60 lines): the table with units, repeats, load; the highest
remaining cost and who owns it; "For the owner". Commits `bench(scode-bench): …` + `docs(notes): …`. Finish with
exactly `hc send t5g 'w42-bench-replay: DONE <n_rows> <headline: CPU per 1000 edits echo vs delta at 10 MiB/64B>'` — then stop.
