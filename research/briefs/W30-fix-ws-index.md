# W30 — fix brief `w30-fix-ws-index`: implement the measured opportunities of ``research/notes/w29-perf-ws-index.md` (+ `research/probes/w29-perf-ws-index/`)` in ``crates/scode-workspace/**`, `crates/scode-index/**``

| | |
|---|---|
| Status | active |
| Owner | orchestrator (terminal t5g) |
| Last updated | 2026-12-16 |
| Depends on | ``research/notes/w29-perf-ws-index.md` (+ `research/probes/w29-perf-ws-index/`)` and their probes under `research/probes/w29-*/`, `AGENTS.md`, `docs/project-structure.md`, `research/notes/ROOT-CORE-SUMMARY.md` |

## Context
W29 measured every hot path with probes (numbers in the reports; nothing there is an estimate unless labeled).
You implement exactly the rows listed below **with proof**, in an isolated worktree. This is still the
correctness-first project: a perf change that weakens an invariant is a revert, not a fix.

## Rows
| row | what (report file:line) | must keep |
|---|---|---|
| O1 | `IgnoreSet::is_ignored` matches on bytes (`watch.rs:200`): no per-path `to_string_lossy` + `replace` + `into_owned` | identical decisions for ASCII, non-UTF-8 and `café`-style names: keep the old string path in the test as the oracle (differential over the fixture names); regression = allocations per 101 101-path pass: before ≈ 518 610, after 0 |
| O2 | Blocking receive instead of polls: `lib.rs:259` (`recv_timeout(10 ms)` + alive flag) and `ignore_engine.rs:392` (`recv_timeout(50 ms)`) become blocking recv with explicit wake on shutdown/drop | SaveWatch exactly-once, shutdown within the existing bound, late-install reconcile (`project.rs:480` drain+replay semantics), the W9/W12 watcher tests; regression = voluntary context switches of the watcher thread over a 10 s idle window: before ≥ 1000, after ≤ 20 |
| O3 | fff `watch()` engine-side retry with backoff (`fff_engine.rs:678`, 5 s budget) so the single-attempt installer never sees a transient failure | `WatchHandle` semantics; the index stays watched; regression = a test that makes the first registration attempt fail (inject) and asserts the handle arrives within the budget |
| O8 | `record_open` fast path without the picker write lock (`fff_engine.rs:876`) | frecency ranking results identical (scorer/index tests); regression = time of `record_open` while a looping search holds the picker: before ≈ 10 ms, after ≤ 1 ms |
| DEFER (owner) | O4 placeholder-index swap (app-side, `project.rs:400`) → goes to `w30-fix-app`; O5 second 75 ms window (SaveWatch model change); O6 lazy metadata; O9 rename-chain allocs; O15 lane hash (persisted hash format) | |

## Setup
- Worktree `/home/thragg/nsh/scode-wt-w30-fix-ws-index` on branch `opt/w30-fix-ws-index` off `feat/root-core` (already created, clean).
  Every shell: `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"; export CARGO_TARGET_DIR=$HOME/cache/w30-fix-ws-index-target; export TMPDIR=$HOME/cache/tmp; export CARGO_BUILD_JOBS=5`.
  `--release` for every number. Never `/tmp`. No subagents. No `unsafe`. Stable toolchain.
- Scope: ``crates/scode-workspace/**`, `crates/scode-index/**`` plus `research/notes/w30-fix-ws-index.md`. No `docs/`, `specs/`, root `Cargo.toml` pins (a new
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

## Report — `research/notes/w30-fix-ws-index.md` (≤ 80 lines)
Header table; findings table (row → fix file:line → test file:line → red assertion quoted → before/after
numbers with load → guard suites run); harness before/after per row; fuzz numbers; workspace totals;
**For the owner** (exact amendment texts: budgets moved, PRD/ADR lines); Disagreements.
Commits on `opt/w30-fix-ws-index`: `perf(<crate>): …` (code + tests), `docs(notes): w30-fix-ws-index`. `git status` clean at the
end; do not merge, push, or touch other worktrees. Finish with exactly
`hc send t5g 'w30-fix-ws-index: DONE <n_fixed>/<n_reverted> <headline: biggest reproduced gain>'` — then stop.
