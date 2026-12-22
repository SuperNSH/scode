# W30 — fix brief `w34-fix-lsp`: implement the measured opportunities of ``research/notes/w33-review-lsp-doc.md` (+ `research/probes/w33-review-lsp-doc/probe/`), `research/notes/w30-fix-lsp.md`` in ``crates/scode-lsp/**``

| | |
|---|---|
| Status | active |
| Owner | orchestrator (terminal t5g) |
| Last updated | 2026-12-16 |
| Depends on | ``research/notes/w33-review-lsp-doc.md` (+ `research/probes/w33-review-lsp-doc/probe/`), `research/notes/w30-fix-lsp.md`` and their probes under `research/probes/w29-*/`, `AGENTS.md`, `docs/project-structure.md`, `research/notes/ROOT-CORE-SUMMARY.md` |

## Context
W29 measured every hot path with probes (numbers in the reports; nothing there is an estimate unless labeled).
You implement exactly the rows listed below **with proof**, in an isolated worktree. This is still the
correctness-first project: a perf change that weakens an invariant is a revert, not a fix.

## Rows
| row | finding (`research/notes/w33-review-lsp-doc.md`) | fix | must keep / red-first |
|---|---|---|---|
| R1 | W33-01 HIGH — watchdog parks forever after spawn/pipe-failure `Degraded` (`server.rs:936,943,950,957`; park `:1173`): those `set_state(Degraded)` paths have no `signal_disconnect`/notify (init-fail `:1044` and disconnect `:1506` do); after the W30 O1 blocking park, a Degraded set after enable+recheck is never observed | make every state transition into `Degraded`/`Failed` notify the watchdog (one `set_state`-level notify, or route all four through the existing signal), and make the park loop re-check state after every wake | red-first: the reviewer's probe (spawn-failure Degraded) must reach `Failed` within the pre-W30 bound (base `d4cdccb`: 2→4→Failed(5) in 400 ms; HEAD today: never) |
| R2 | W33-02 MEDIUM — didChange flush wedges forever on a URI that fails `Url::parse` (typed encode `client.rs:595`): pending retained, `Err` on every flush, while didOpen sent the uri verbatim (base sent both) | validate the document URI once at open (fail there with `E_LSP` + detail) **and** make the flush use the same uri the didOpen used; a flush error must drop or retry per the existing sync rules, never wedge | red-first: reviewer's `uri` probe — HEAD flush1=flush2=Err, no didChange; must match base (`Ok(1)` + didChange sent) or fail at open |
| R3 | W33-03 MEDIUM — `o6` absolute 900 ns bound passes pre-fix at low load (853 ns on base) | replace with an in-process ratio assertion (fast chain vs checked chain measured in the same process, bound ≥ 1.5×) plus a generous absolute ceiling; same for any other absolute-ns bound in the file that is within 2× of the pre-fix value | quote the red run on base with the new assertion |
| R4 | W33-04 LOW — thread-local counting excludes worker-thread allocations (o3 pre-fix 7 086 vs bound 6 000 = 1.18× margin; the comment over-claims) | fix the comment; set the o3 bound to 5 000 (HEAD 4 085, pre-fix 7 086) and state in the test why thread-local counting is used | base red + HEAD green, 5 runs |

## Setup
- Worktree `/home/thragg/nsh/scode-wt-w34-fix-lsp` on branch `opt/w34-fix-lsp` off `feat/root-core` (already created, clean).
  Every shell: `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"; export CARGO_TARGET_DIR=$HOME/cache/w34-fix-lsp-target; export TMPDIR=$HOME/cache/tmp; export CARGO_BUILD_JOBS=5`.
  `--release` for every number. Never `/tmp`. No subagents. No `unsafe`. Stable toolchain.
- Scope: ``crates/scode-lsp/**`` plus `research/notes/w34-fix-lsp.md`. No `docs/`, `specs/`, root `Cargo.toml` pins (a new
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

## Report — `research/notes/w34-fix-lsp.md` (≤ 80 lines)
Header table; findings table (row → fix file:line → test file:line → red assertion quoted → before/after
numbers with load → guard suites run); harness before/after per row; fuzz numbers; workspace totals;
**For the owner** (exact amendment texts: budgets moved, PRD/ADR lines); Disagreements.
Commits on `opt/w34-fix-lsp`: `perf(<crate>): …` (code + tests), `docs(notes): w34-fix-lsp`. `git status` clean at the
end; do not merge, push, or touch other worktrees. Finish with exactly
`hc send t5g 'w34-fix-lsp: DONE <n_fixed>/<n_reverted> <headline: biggest reproduced gain>'` — then stop.
