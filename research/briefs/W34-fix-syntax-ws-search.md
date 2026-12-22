# W30 — fix brief `w34-fix-syntax-ws-search`: implement the measured opportunities of ``research/notes/w33-review-syntax-ws-search.md` (+ `research/probes/w33-review-syntax-ws-search/`), the W30 notes it audited` in ``crates/scode-syntax/**`, `crates/scode-languages/**`, `crates/scode-index/**`, `crates/scode-search/**`, the app highlight call site in `crates/scode-app/src/features.rs` (F2 test target only) and `research/probes/w29-perf-search/``

| | |
|---|---|
| Status | active |
| Owner | orchestrator (terminal t5g) |
| Last updated | 2026-12-16 |
| Depends on | ``research/notes/w33-review-syntax-ws-search.md` (+ `research/probes/w33-review-syntax-ws-search/`), the W30 notes it audited` and their probes under `research/probes/w29-*/`, `AGENTS.md`, `docs/project-structure.md`, `research/notes/ROOT-CORE-SUMMARY.md` |

## Context
W29 measured every hot path with probes (numbers in the reports; nothing there is an estimate unless labeled).
You implement exactly the rows listed below **with proof**, in an isolated worktree. This is still the
correctness-first project: a perf change that weakens an invariant is a revert, not a fix.

## Rows
| row | finding (`research/notes/w33-review-syntax-ws-search.md`) | fix | must keep / red-first |
|---|---|---|---|
| F1 | S-O3 timing test passes pre-fix (bound 19.0 ms; base min 17.8 ms) | replace with an in-process discriminating assertion: compile the highlight query both ways (direct `Query::new` vs a `HighlightConfiguration`-style two-query compile) in the same run and assert the direct path is faster by ≥ the measured margin, plus a generous absolute ceiling | quote the red run on the merge parent with the new assertion |
| F2 | S-O2 test passes pre-fix (block highlight code was unchanged; the red was a temporary variant) | keep it but relabel as a characterization guard; add a real regression test for the app call site: `features.rs` highlight-after-edit requests changed+viewport ranges only (assert the requested byte range ≤ N × viewport for a 1-char edit) — red on the merge parent | quote the red run |
| F3 | fff watch retry: shutdown during the ≤ 5 s `wait_for_satcher` slice is not rechecked before `picker.watch()` registers (`fff_engine.rs:833-840`), racing `close()` | re-check shutdown immediately before registering (and after), unregistering if shutdown won; `close()` must never leave a registered watcher behind | red-first with an injected shutdown mid-wait test (public-API seam if needed) |
| F8 | white-box retry test (helper not on the merge parent) | add the public-API injection test (transient watcher failure → `watch()` succeeds within the budget) and keep the unit test | quote the red run on the merge parent |
| F4 | lazy folds/brackets warnings surfaced only via `drain_warnings`, which has no production caller | make `register_all` collect and log them through the existing `tracing::warn!` path at first use (or expose them on the first `folds`/`brackets_at` result as a warning field — pick the smallest API change), update the app to surface them in `poll_events` as a `Notice`-type event if one exists, else log | warnings visible in production; test |
| F5 | highlight clips a token whose range starts inside a multi-byte char (`document.rs:1142`) | snap clip starts/ends outward to char boundaries (tokens stay editor-slice-able); equivalence with clip-merge(full) must still hold | red-first with the reviewer's `syntax-edges` probe as a test |
| F6 | `on_file_done` fires after a cancel inside the final `on_match` on the disk path (`text.rs:1174`; also `structural.rs:1050`); slice path suppresses it | re-check cancel before `on_file_done` on every path; semantics identical across paths | red-first with the reviewer's `search-order` probe as a test |
| F7 | committed W29 search probe no longer compiles (by-value `on_match`) | fix the four sink signatures in `research/probes/w29-perf-search/src/main.rs`; README command must run | `cargo build --release` of the probe succeeds |

## Setup
- Worktree `/home/thragg/nsh/scode-wt-w34-fix-syntax-ws-search` on branch `opt/w34-fix-syntax-ws-search` off `feat/root-core` (already created, clean).
  Every shell: `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"; export CARGO_TARGET_DIR=$HOME/cache/w34-fix-syntax-ws-search-target; export TMPDIR=$HOME/cache/tmp; export CARGO_BUILD_JOBS=5`.
  `--release` for every number. Never `/tmp`. No subagents. No `unsafe`. Stable toolchain.
- Scope: ``crates/scode-syntax/**`, `crates/scode-languages/**`, `crates/scode-index/**`, `crates/scode-search/**`, the app highlight call site in `crates/scode-app/src/features.rs` (F2 test target only) and `research/probes/w29-perf-search/`` plus `research/notes/w34-fix-syntax-ws-search.md`. No `docs/`, `specs/`, root `Cargo.toml` pins (a new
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

## Report — `research/notes/w34-fix-syntax-ws-search.md` (≤ 80 lines)
Header table; findings table (row → fix file:line → test file:line → red assertion quoted → before/after
numbers with load → guard suites run); harness before/after per row; fuzz numbers; workspace totals;
**For the owner** (exact amendment texts: budgets moved, PRD/ADR lines); Disagreements.
Commits on `opt/w34-fix-syntax-ws-search`: `perf(<crate>): …` (code + tests), `docs(notes): w34-fix-syntax-ws-search`. `git status` clean at the
end; do not merge, push, or touch other worktrees. Finish with exactly
`hc send t5g 'w34-fix-syntax-ws-search: DONE <n_fixed>/<n_reverted> <headline: biggest reproduced gain>'` — then stop.
