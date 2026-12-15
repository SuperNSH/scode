# W30 — fix brief `w30-fix-search`: implement the measured opportunities of ``research/notes/w29-perf-search.md` (+ `research/probes/w29-perf-search/`)` in ``crates/scode-search/**`, plus the single call site `crates/scode-app/src/search.rs:251` for O3 and the `on_match` consumers for O6`

| | |
|---|---|
| Status | active |
| Owner | orchestrator (terminal t5g) |
| Last updated | 2026-12-16 |
| Depends on | ``research/notes/w29-perf-search.md` (+ `research/probes/w29-perf-search/`)` and their probes under `research/probes/w29-*/`, `AGENTS.md`, `docs/project-structure.md`, `research/notes/ROOT-CORE-SUMMARY.md` |

## Context
W29 measured every hot path with probes (numbers in the reports; nothing there is an estimate unless labeled).
You implement exactly the rows listed below **with proof**, in an isolated worktree. This is still the
correctness-first project: a perf change that weakens an invariant is a revert, not a fix.

## Rows
| row | what (report file:line) | must keep |
|---|---|---|
| O1 | One `Searcher` per worker in `search_contents` (`text.rs:1741-1751` builds per file; 72 KB buffer alloc/build per file) | identical match counts/offsets (the 30k-query rg differential + existing tests); regression = allocations per 2000-file sweep: before ≈ 4000 / 147 MB, after ≤ 100 / 1 MB |
| O2 | Defer `Utf16Mapper` to the first match + `memchr` line starts + fast UTF-16 length (`text.rs:1429`, `:1730`; `structural.rs:1335`) | absent-slice results identical; UTF-16 offsets identical (the probe's equivalence checks become tests); regression = 5 MB ASCII no-match file: before ≈ 5.3 ms / 2.1 MB, after ≤ 1.5 ms / 1.2 MB |
| O3 | Single compiled bundle: `validate` returns matcher + range-regex + resolved case, threaded through `search_text`/`search_slice` (`text.rs:191`, `:1264-1265`, `:1617-1618`); the app dirty loop reuses it (`crates/scode-app/src/search.rs:251` — the only app call site you may touch) | same results as compiling twice; regression = regex internal sweep: before ≈ 6.46 ms / 14 943 allocs, after ≤ 3.5 ms / 8 000 |
| O4 | Prefilter ordered sub-chunks ≤ 256 files via a bounded ordered pipeline (`text.rs:1523`; chunk = paths/workers = 16 667 @100k) | **result ordering identical to today** (the rg differential is ordered), SearchCancel (`specs/tla/SearchCancel.tla`: inflight ≤ cap, cancel stops rows), backpressure bounded; regression = time-to-first-send on a 2000-file sweep: before ≈ 4.2 ms, after ≤ 2.5 ms |
| O5 | `read_capped` reserves from existing metadata (`text.rs:1754-1773`, `:1792`) | bytes = content bytes; oversize/binary cap tests; regression = bytes per 2000-file sweep: before ≈ 8.15 MB, after ≤ 4.5 MB |
| O6 | `on_match(&FileMatch)` / `on_match(&StructuralMatch)` (`text.rs:1183`, `:1686`; `structural.rs:1075`) — update every consumer in the workspace (scode-app tests included); retaining sinks clone | `on_file_done` prefix semantics; regression = allocations per 10k matches: before ≈ 40 002, after ≤ 20 100 |
| O7 | Lang filter without `to_ascii_lowercase` per file (`structural.rs:1128`; keys lowered at `:1106` → `eq_ignore_ascii_case`) | extension equality semantics; structural language-filter tests; regression = allocations per 100k checks: before 100 000, after 0 |
| DEFER (owner) | D1 structural literal prefilter (false-negative risk), D2 compile cache, D3 walker bigram prefilter, D4 session-owned pool, D5 fff paging measure, D6 dirty-rope copy | |

## Setup
- Worktree `/home/thragg/nsh/scode-wt-w30-fix-search` on branch `opt/w30-fix-search` off `feat/root-core` (already created, clean).
  Every shell: `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"; export CARGO_TARGET_DIR=$HOME/cache/w30-fix-search-target; export TMPDIR=$HOME/cache/tmp; export CARGO_BUILD_JOBS=5`.
  `--release` for every number. Never `/tmp`. No subagents. No `unsafe`. Stable toolchain.
- Scope: ``crates/scode-search/**`, plus the single call site `crates/scode-app/src/search.rs:251` for O3 and the `on_match` consumers for O6` plus `research/notes/w30-fix-search.md`. No `docs/`, `specs/`, root `Cargo.toml` pins (a new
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

## Report — `research/notes/w30-fix-search.md` (≤ 80 lines)
Header table; findings table (row → fix file:line → test file:line → red assertion quoted → before/after
numbers with load → guard suites run); harness before/after per row; fuzz numbers; workspace totals;
**For the owner** (exact amendment texts: budgets moved, PRD/ADR lines); Disagreements.
Commits on `opt/w30-fix-search`: `perf(<crate>): …` (code + tests), `docs(notes): w30-fix-search`. `git status` clean at the
end; do not merge, push, or touch other worktrees. Finish with exactly
`hc send t5g 'w30-fix-search: DONE <n_fixed>/<n_reverted> <headline: biggest reproduced gain>'` — then stop.
