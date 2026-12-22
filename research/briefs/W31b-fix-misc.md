# W30 — fix brief `w31b-fix-misc`: implement the measured opportunities of ``research/notes/w29-xcut.md` (+ `research/probes/w29-xcut/`)` in ``crates/scode-index/**`, `crates/scode-app/src/project.rs` (X3 only) and `crates/scode-app/src/features.rs` (X12 only), `crates/scode-lsp/src/features.rs` (X11) and thread names in `crates/scode-lsp/src/**`, `crates/scode-workspace/src/watch.rs` (names only)`

| | |
|---|---|
| Status | active |
| Owner | orchestrator (terminal t5g) |
| Last updated | 2026-12-16 |
| Depends on | ``research/notes/w29-xcut.md` (+ `research/probes/w29-xcut/`)` and their probes under `research/probes/w29-*/`, `AGENTS.md`, `docs/project-structure.md`, `research/notes/ROOT-CORE-SUMMARY.md` |

## Context
W29 measured every hot path with probes (numbers in the reports; nothing there is an estimate unless labeled).
You implement exactly the rows listed below **with proof**, in an isolated worktree. This is still the
correctness-first project: a perf change that weakens an invariant is a revert, not a fix.

## Rows
| row | what (report file:line) | must keep |
|---|---|---|
| X2b | fff engine debouncer: replace the 25 ms tick with blocking receive + explicit wake (`crates/scode-index/src/fff_engine.rs`, the debouncer loop; same pattern as `lib.rs:262-268` merged in `c19c295`) | fff watch semantics (events coalesced exactly as today; `WatchHandle` delivery), shutdown on drop; regression = settled-idle voluntary switches over 10 s after a 100k open: before ≈ 400 (40/s), after ≤ 20 |
| X3 | Name every spawned thread (`crates/scode-index/src/lib.rs:262`, `fff_engine.rs`, `ignore_engine.rs`, `crates/scode-app/src/project.rs:413`, `crates/scode-lsp` reader/writer threads, `crates/scode-workspace/src/watch.rs`) and surface `index.watch()` errors instead of `project.rs:460 .ok()` (→ `RescanNeeded`/installer failure path like `project.rs:445`) | behaviour unchanged except the error is now reported; regression = a failing `watch()` surfaces an event (inject) instead of being swallowed |
| X12 | `cancel_wait` polls a flag every 2 ms per in-flight LSP request (`crates/scode-app/src/features.rs:592`) → condvar/notify | cancellation semantics + the cancellation tests in `features.rs`; regression = wake-ups over 10 s with one pending request: before ≈ 5000, after ≤ 20 |
| X11 | `convert_diagnostics` by value (`crates/scode-lsp/src/features.rs:98-139`): no `String` → `Box<str>` copies | identical output; regression = allocs per 5k diagnostics: before 20 004, after ≤ 12 000 |
| X1 (owner) | fff background build after a 100k open (26 % CPU for 10–30 s vs PRD 100 "idle after 5 s"): do not change the dependency; measure whether building with `nice`/idle-priority threads or a larger batch cadence keeps the PRD line reachable; otherwise write the owner line (budget amendment) | |

## Setup
- Worktree `/home/thragg/nsh/scode-wt-w31b-fix-misc` on branch `opt/w31b-fix-misc` off `feat/root-core` (already created, clean).
  Every shell: `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"; export CARGO_TARGET_DIR=$HOME/cache/w31b-fix-misc-target; export TMPDIR=$HOME/cache/tmp; export CARGO_BUILD_JOBS=5`.
  `--release` for every number. Never `/tmp`. No subagents. No `unsafe`. Stable toolchain.
- Scope: ``crates/scode-index/**`, `crates/scode-app/src/project.rs` (X3 only) and `crates/scode-app/src/features.rs` (X12 only), `crates/scode-lsp/src/features.rs` (X11) and thread names in `crates/scode-lsp/src/**`, `crates/scode-workspace/src/watch.rs` (names only)` plus `research/notes/w31b-fix-misc.md`. No `docs/`, `specs/`, root `Cargo.toml` pins (a new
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
   (expect the HEAD total plus your new tests; 0 failed).
5. A row that breaks an invariant or cannot be made red-first is **not shipped**: revert it and record it
   under "Disagreements, with evidence".

## Report — `research/notes/w31b-fix-misc.md` (≤ 80 lines)
Header table; findings table (row → fix file:line → test file:line → red assertion quoted → before/after
numbers with load → guard suites run); harness before/after per row; fuzz numbers; workspace totals;
**For the owner** (exact amendment texts: budgets moved, PRD/ADR lines); Disagreements.
Commits on `opt/w31b-fix-misc`: `perf(<crate>): …` (code + tests), `docs(notes): w31b-fix-misc`. `git status` clean at the
end; do not merge, push, or touch other worktrees. Finish with exactly
`hc send t5g 'w31b-fix-misc: DONE <n_fixed>/<n_reverted> <headline: biggest reproduced gain>'` — then stop.
