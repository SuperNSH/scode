# W30 — fix brief `w30-fix-syntax`: implement the measured opportunities of ``research/notes/w29-perf-syntax.md` (+ `research/probes/w29-perf-syntax/`)` in ``crates/scode-syntax/**`, `crates/scode-languages/**`, and in `crates/scode-app/**` only the reparse/highlight call sites the rows name (`features.rs:91`, the highlight call in `features.rs`/`document.rs`)`

| | |
|---|---|
| Status | active |
| Owner | orchestrator (terminal t5g) |
| Last updated | 2026-12-16 |
| Depends on | ``research/notes/w29-perf-syntax.md` (+ `research/probes/w29-perf-syntax/`)` and their probes under `research/probes/w29-*/`, `AGENTS.md`, `docs/project-structure.md`, `research/notes/ROOT-CORE-SUMMARY.md` |

## Context
W29 measured every hot path with probes (numbers in the reports; nothing there is an estimate unless labeled).
You implement exactly the rows listed below **with proof**, in an isolated worktree. This is still the
correctness-first project: a perf change that weakens an invariant is a revert, not a fix.

## Rows
| row | what (report file:line) | must keep |
|---|---|---|
| S-O1 | App: drop the redundant reopen-on-`has_error` after a successful `reparse` (`crates/scode-app/src/features.rs:91` discards the ranges and reopens fresh; the Document F2 redo at `document.rs:984` already guarantees fresh-equivalence) | fresh ≡ incremental: `assert_matches_fresh` (`crates/scode-languages/tests/acceptance.rs:84`), proptest `incremental_equals_full_after_100_random_edits` (:182), `w13_medium2_incremental_sexp_matches_fresh_when_edit_introduces_error`; regression = error-keystroke reparse path must not reopen: allocs/time of the app's edit+highlight on an error edit (before ≈ 12 ms, after ≤ 8 ms) |
| S-O2 | Highlights for changed + viewport ranges only via the existing range API (`document.rs:1123`; PRD 050 §4 step 3) | `highlight_slicing_progresses_and_concatenates`; probe equivalence block == clip-merge(full) becomes a test; regression = highlight after a 1-char edit in a 1k-line doc: before ≈ 5.4 ms, after ≤ 1.5 ms |
| S-O3 | Bypass `HighlightConfiguration` for highlights (`pack.rs:210` → direct `Query::new` + the existing capture-kind map `pack.rs:244`) | token identity (`golden_rust_tokens`, acceptance suite); regression = register_pack p50: before ≈ 23.9 ms, after ≤ 21 ms |
| S-O4 | Lazy folds/brackets compile-on-first-use (`pack.rs:282`) | warnings surface at first use (adjust the warning test to the new point; `broken_query_disables_only_that_language` semantics intact); regression = register_pack p50 after S-O3+S-O4 ≤ 19 ms (floor measured 16.5–18) |
| S-O5 | Opt-in `changed_ranges` (`document.rs:996`): skip `ts_tree_get_changed_ranges` when the caller discards it (the only production consumer does) | `reparse_changed_ranges_*` tests unchanged when requested; regression = clean reparse p50: before ≈ 0.97 ms, after ≤ 0.8 ms |
| NO (do not touch) | O6 pattern pruning (noise-level, changes captures), O7 speculative parallel parse (unmeasured cancel cost), O8 keeping the ERROR tree (breaks sexp==fresh), O9 parallel Query::new (no gain), O10 stripping predicates (changes tokens) | |
| Harness | `syntax_register_pack` and `syntax_reparse_1char_1k` rows before/after (≥ 2 runs); the owner text must state the measured floor and propose the new budget line exactly | |

## Setup
- Worktree `/home/thragg/nsh/scode-wt-w30-fix-syntax` on branch `opt/w30-fix-syntax` off `feat/root-core` (already created, clean).
  Every shell: `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"; export CARGO_TARGET_DIR=$HOME/cache/w30-fix-syntax-target; export TMPDIR=$HOME/cache/tmp; export CARGO_BUILD_JOBS=5`.
  `--release` for every number. Never `/tmp`. No subagents. No `unsafe`. Stable toolchain.
- Scope: ``crates/scode-syntax/**`, `crates/scode-languages/**`, and in `crates/scode-app/**` only the reparse/highlight call sites the rows name (`features.rs:91`, the highlight call in `features.rs`/`document.rs`)` plus `research/notes/w30-fix-syntax.md`. No `docs/`, `specs/`, root `Cargo.toml` pins (a new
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

## Report — `research/notes/w30-fix-syntax.md` (≤ 80 lines)
Header table; findings table (row → fix file:line → test file:line → red assertion quoted → before/after
numbers with load → guard suites run); harness before/after per row; fuzz numbers; workspace totals;
**For the owner** (exact amendment texts: budgets moved, PRD/ADR lines); Disagreements.
Commits on `opt/w30-fix-syntax`: `perf(<crate>): …` (code + tests), `docs(notes): w30-fix-syntax`. `git status` clean at the
end; do not merge, push, or touch other worktrees. Finish with exactly
`hc send t5g 'w30-fix-syntax: DONE <n_fixed>/<n_reverted> <headline: biggest reproduced gain>'` — then stop.
