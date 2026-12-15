# W30 — fix brief `w30-fix-app`: implement the measured opportunities of ``research/notes/w29-perf-app.md`, `research/notes/w29-bind.md`, `research/notes/w29-perf-ws-index.md` (O4) (+ their probes)` in ``crates/scode-app/**``

| | |
|---|---|
| Status | active |
| Owner | orchestrator (terminal t5g) |
| Last updated | 2026-12-16 |
| Depends on | ``research/notes/w29-perf-app.md`, `research/notes/w29-bind.md`, `research/notes/w29-perf-ws-index.md` (O4) (+ their probes)` and their probes under `research/probes/w29-*/`, `AGENTS.md`, `docs/project-structure.md`, `research/notes/ROOT-CORE-SUMMARY.md` |

## Context
W29 measured every hot path with probes (numbers in the reports; nothing there is an estimate unless labeled).
You implement exactly the rows listed below **with proof**, in an isolated worktree. This is still the
correctness-first project: a perf change that weakens an invariant is a revert, not a fix.

## Rows
| row | what (report file:line) | must keep |
|---|---|---|
| A-O1 | `input_edits_for_delta` single pass, no evolving-text clone/rescan (`features.rs:35`; callers `project.rs:277`, `:1311`) | v4 ≡ v0 differential (300 random cases incl. unicode/newline edits) becomes a proptest; regression = 99-edit batch: before ≈ 165 ms, after ≤ 5 ms; 1-edit: before ≈ 812 µs, after ≤ 450 µs |
| A-O2 | `find_locked` incremental line/UTF-16 coords, one ascending pass (`search.rs:126`) | ranges identical per match (existing find tests + multi-line/CJK cases); regression = find_regex on 10 MB: before ≈ 5.5 ms, after ≤ 4.5 ms |
| A-O3 | `save_locked`: read the original lazily, only when dirty (`project.rs:201`) | backup-before-first-dirty-write unchanged (`backup_before_first_write_keeps_original_snapshot`); regression = bytes per clean save: before ≈ 4.26 MB, after ≤ 3.8 MB |
| A-O4 | `poll_events`: replace the 3 ms sleep loop with a condvar/notify wait (`poll.rs:601`, `:882`) — same timeout and batch semantics | poll tests (the `w26` module in poll.rs + app poll tests); regression = voluntary context switches over a 10 s idle window with a project open: before ≈ 310 wakes/s, after ≤ 1/s; `poll_events(0)` stays non-blocking (≤ 50 µs) |
| A-L6 | Publish the ignore index immediately at open and swap to fff when ready (`project.rs:400`): first rows from the ignore engine (measured 7.3 ms to first>0 vs 113 ms fff sync open) | `IndexReady` partial/complete contract (`poll.rs:714`): quick_open/search stay correct during the window (document the ordering difference), swap is atomic for readers, a fff failure leaves the ignore index live; regression = open→first-rows on the harness 100k fixture by the harness method: before 83–107 ms, after ≤ 40 ms p50 (budget 100) |
| A-B2 | Revision-keyed folds cache (`features.rs:654`): full-file folds computed once per (doc, revision) | invalidated on every edit/reload/revert; regression = second `folds` call on a 10k-line doc: before ≈ 26.6 ms, after ≤ 0.1 ms (first call unchanged — say so for the bridge) |
| A-O6 (optional) | Session persist coalescing per open (`lib.rs:288`; `project.rs:157`, `:177`): at most one write per 500 ms quiet window **and** a synchronous write on close_project and before any read of the session | session restore fidelity tests; a crash inside the window may lose the last tab(s) — state this trade-off for the owner; if you judge it unacceptable, do not ship it |
| NO (do not touch) | O8 FxHash maps (below noise), O9 HashSet dirty filter (measured worse), O11 chunked find scan (correctness risk, small share) | |

## Setup
- Worktree `/home/thragg/nsh/scode-wt-w30-fix-app` on branch `opt/w30-fix-app` off `feat/root-core` (already created, clean).
  Every shell: `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"; export CARGO_TARGET_DIR=$HOME/cache/w30-fix-app-target; export TMPDIR=$HOME/cache/tmp; export CARGO_BUILD_JOBS=5`.
  `--release` for every number. Never `/tmp`. No subagents. No `unsafe`. Stable toolchain.
- Scope: ``crates/scode-app/**`` plus `research/notes/w30-fix-app.md`. No `docs/`, `specs/`, root `Cargo.toml` pins (a new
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

## Report — `research/notes/w30-fix-app.md` (≤ 80 lines)
Header table; findings table (row → fix file:line → test file:line → red assertion quoted → before/after
numbers with load → guard suites run); harness before/after per row; fuzz numbers; workspace totals;
**For the owner** (exact amendment texts: budgets moved, PRD/ADR lines); Disagreements.
Commits on `opt/w30-fix-app`: `perf(<crate>): …` (code + tests), `docs(notes): w30-fix-app`. `git status` clean at the
end; do not merge, push, or touch other worktrees. Finish with exactly
`hc send t5g 'w30-fix-app: DONE <n_fixed>/<n_reverted> <headline: biggest reproduced gain>'` — then stop.
