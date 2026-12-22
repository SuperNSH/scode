# W30 — fix brief `w30-fix-lsp`: implement the measured opportunities of ``research/notes/w29-perf-lsp.md` (+ `research/probes/w29-perf-lsp/`)` in ``crates/scode-lsp/**``

| | |
|---|---|
| Status | active |
| Owner | orchestrator (terminal t5g) |
| Last updated | 2026-12-16 |
| Depends on | ``research/notes/w29-perf-lsp.md` (+ `research/probes/w29-perf-lsp/`)` and their probes under `research/probes/w29-*/`, `AGENTS.md`, `docs/project-structure.md`, `research/notes/ROOT-CORE-SUMMARY.md` |

## Context
W29 measured every hot path with probes (numbers in the reports; nothing there is an estimate unless labeled).
You implement exactly the rows listed below **with proof**, in an isolated worktree. This is still the
correctness-first project: a perf change that weakens an invariant is a revert, not a fix.

## Rows
| row | what (report file:line) | must keep |
|---|---|---|
| O1 | Watchdog: drop the 25 ms timeout poll in `wait_for_disconnect` (server.rs:1102): `enable()` first, then re-check pending/Degraded (the re-check at :1099 already exists) | the M4 lost-wakeup race guard: watchdog tests + integration restart tests + `notify-*` tests; regression = voluntary-context-switch count over a 10 s idle window with a live mock client (before ≈ 532, after ≤ 20) |
| O2 | Rope mirror in `DocumentSync::did_change` (sync.rs:373-374): clone the coords rope, ropey insert/remove, `DocCoords::from_rope`; materialize a `String` only on a full-send flush | the LspSync text invariant (mirror text == server text after every didChange) and the W10 concurrent fuzz; regression = allocs per didChange on a 1 MB doc (before ≈ 1103, after ≤ 20) |
| O3 | Typed response decode: `ReqQueue` carries bytes/`RawValue`; `features` decode with `from_slice` into typed envelopes (transport.rs:401, client.rs:1661/1728/1884/1984/2177) | the apply guard + error mapping; mock-server feature tests for every request kind; regression = allocs per completion reply of 1000 items (before ≈ 21 010, after ≤ 6 000) |
| O4 | Typed didChange encode: serialize `DidChangeTextDocumentParams` instead of `json!` per change + `to_value(range)` + the `json!` wrap (client.rs:605, transport.rs:487) | wire equivalence (key order may differ; a probe asserts parsed-`Value` equality — keep it as a test); regression = allocs per 200-change didChange (before ≈ 5 217, after ≤ 400) |
| O5 | `ContentChangeOut.text` `Box<str>` → `Arc<str>` (sync.rs:115) so `flush_due` peeks clone refcounts | peek/commit prefix semantics (F1); sync flush/commit tests + the W10 concurrent fuzz; regression = allocs for 200 peeked 4 KB changes (before ≈ 20 201, after ≤ 400) |
| O6 | Conversion chain: drop the redundant re-validation in `line_col_to_lsp` (positions.rs:58) when called after `utf16_to_line_col` (sync.rs:359-368) | the M1 bounds check stays on the outer entry points; positions tests incl. unicode; regression = allocs/time per range (before 1.6 µs unicode, after ≤ 0.9 µs) |
| O7+O8+O9 | Framing bundle: `fill_buf` chunk `extend` instead of `resize(len, 0)` zeroing (transport.rs:322); `memchr` for the newline in `read_line_bounded` (transport.rs:56, memchr 2.8.4 is already a workspace pin); borrowed `&str` header parse without per-line `to_string` (transport.rs:228) | exact frame bytes, bounded-header semantics, header parse equivalence: transport roundtrip + frame_caps tests; regression = allocs per frame header line (before 1, after 0) and µs per 650 KB frame read (before ≈ 27.7, after ≤ 22) |
| O11 | `DiagnosticsStore` borrowed-key lookups (server.rs:396 builds 2 `Box`es per call; snapshot scans all keys) + `Notify`/condvar instead of the 10 ms poll in `diagnostics_debounced` (client.rs:1271) | generation monotonicity + the publish debounce window semantics; diagnostics tests; regression = idle wake-ups over 10 s (before ≥ 1000, after ≤ 20) and allocs per generation lookup (before 2, after 0) |
| NO (do not touch) | O12 `float_roundtrip` (a harness 1-ULP record depends on it), O13, O14 — measured no gain | |

## Setup
- Worktree `/home/thragg/nsh/scode-wt-w30-fix-lsp` on branch `opt/w30-fix-lsp` off `feat/root-core` (already created, clean).
  Every shell: `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"; export CARGO_TARGET_DIR=$HOME/cache/w30-fix-lsp-target; export TMPDIR=$HOME/cache/tmp; export CARGO_BUILD_JOBS=5`.
  `--release` for every number. Never `/tmp`. No subagents. No `unsafe`. Stable toolchain.
- Scope: ``crates/scode-lsp/**`` plus `research/notes/w30-fix-lsp.md`. No `docs/`, `specs/`, root `Cargo.toml` pins (a new
  dependency needs the orchestrator: propose it in the report; prefer std and already-pinned deps).
- Rules that stay: `#![forbid(unsafe_code)]`, `#![deny(missing_docs)]`, `ScodeResult<T>` on public fns, no
  panics on public input, no nsh/tree-sitter types in non-owner crates.
- Read first: `~/.agents/skills/rust-fast-path-equivalence/SKILL.md` and `rust-fast-architecture`, the
  report(s) above in full, and every test the report names as a guard.

## Method, per row
1. **Red first.** Write the regression test that encodes the measured gain: an allocation-count assertion
   (a `#[global_allocator]` counting allocator in the crate's test target, or `scode-bench`'s
   `alloc_tracker` pattern) and/or a timing assertion whose bound sits above the after-p95 with ≥ 3× margin
   and below the before-p50; for "no polling" rows, a voluntary-context-switch assertion over an idle window.
   Run it on the pre-fix code and quote the failing assertion in the report.
2. Implement what the report describes (its file:line), keeping the named invariant; the equivalence /
   differential suites the report names stay green — run them before and after.
3. **Measure**: run the report's probe against the worktree's crates (copy the probe, repoint its path deps
   to the worktree) before → after; then the harness rows covering the path
   (`cargo run --release -p scode-bench -- --scenario <name>`), ≥ 2 runs, p50 compared, `uptime` noted.
   If a gain does not reproduce, keep the change only if the regression test is still meaningfully better;
   otherwise revert it and say so.
4. **Re-verify**: `cargo test -p <crates> --all-targets` (plus `--ignored` where the crate has real-server
   tests), the differential fuzz the report names (≥ 60 s), `cargo clippy --workspace --all-targets --
   -D warnings`, `cargo fmt --all -- --check`, then `cargo test --workspace --no-fail-fast`
   (expect 660 passed / 0 failed / 5 ignored at this HEAD plus your new tests).
5. A row that breaks an invariant or cannot be made red-first is **not shipped**: revert it and record it
   under "Disagreements, with evidence".

## Report — `research/notes/w30-fix-lsp.md` (≤ 80 lines)
Header table; findings table (row → fix file:line → test file:line → red assertion quoted → before/after
numbers with load → guard suites run); harness before/after per row; fuzz numbers; workspace totals;
**For the owner** (exact amendment texts: budgets moved, PRD/ADR lines); Disagreements.
Commits on `opt/w30-fix-lsp`: `perf(<crate>): …` (code + tests), `docs(notes): w30-fix-lsp`. `git status` clean at the
end; do not merge, push, or touch other worktrees. Finish with exactly
`hc send t5g 'w30-fix-lsp: DONE <n_fixed>/<n_reverted> <headline: biggest reproduced gain>'` — then stop.
