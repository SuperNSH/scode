# W30 — fix brief `w38-fix-lsp`: implement the measured opportunities of ``research/notes/w37-review-lsp.md` (+ `research/probes/w37-review-lsp/`), `research/notes/w36-fix-lsp.md`` in ``crates/scode-lsp/**``

| | |
|---|---|
| Status | active |
| Owner | orchestrator (terminal t5g) |
| Last updated | 2026-12-16 |
| Depends on | ``research/notes/w37-review-lsp.md` (+ `research/probes/w37-review-lsp/`), `research/notes/w36-fix-lsp.md`` and their probes under `research/probes/w29-*/`, `AGENTS.md`, `docs/project-structure.md`, `research/notes/ROOT-CORE-SUMMARY.md` |

## Context
W29 measured every hot path with probes (numbers in the reports; nothing there is an estimate unless labeled).
You implement exactly the rows listed below **with proof**, in an isolated worktree. This is still the
correctness-first project: a perf change that weakens an invariant is a revert, not a fix.

## Rows
| row | finding (`research/notes/w37-review-lsp.md`) | fix | must keep / red-first |
|---|---|---|---|
| R1 | W37-01 HIGH — `did_close` holds the docs guard while locking `uri_index` (`sync.rs:696-698`), the inverse of the documented order "uri_index before docs" that `rename_uri`/`validate_rename_uri` take → concurrent close+rename deadlocks | make every path take the locks in the documented order (or drop `docs` before touching `uri_index`); add a lock-order test that runs N rename threads against N open/close threads with a watchdog (must complete within the bound); red-first with the reviewer's `deadlock` probe | LspSync; no behaviour change otherwise |
| R2 | W37-02 HIGH — `did_rename_files` takes no `flush_lock`: validate→notify→repoint is non-atomic vs flush/open/close (`client.rs:2238-2290`) | take `flush_lock` for the whole operation and make it two-phase: validate **all** renames first (nothing mutated), then notify, then repoint all; a failure after notify must be impossible by construction (validate-before-mutate is the rule everywhere else in this crate); red-first with the `renamerace2` probe | didRenameFiles wire semantics; stale/rev rules |
| R3 | W37-03 MEDIUM — `did_open` has no canonical-URI conflict check (`sync.rs:254-288`): two DocIds with the same canonical URI corrupt `uri_index` | refuse a second open of the same canonical URI with `Err(E_LSP, detail)` like `rename_uri` does (or, if the LSP spec allows re-open of a closed doc, keep that path: a closed doc's URI may be reopened); red-first with the `collision` probe | open/close lifecycle tests |
| R4 | W37-04 MEDIUM — o7 proof void (ceiling only) | median-of-≥9-runs ratio ≥ 1.00 between the fast and checked chains measured interleaved in-process (the W35 proposal); if even that is unstable, delete the timing half and say so | 5 release runs green; red on the merge parent |
| R5 | W37-05 LOW — diagnostics(uri)/has_diagnostics/diagnostics_generation/diagnostics_debounced pass the caller URI verbatim to the canonical-keyed store (`client.rs:1274-1296`, `server.rs:346-443`) | canonicalize the caller URI (parse → canonical string) before every store lookup/insert; unparseable → the existing empty/0 behaviour; red-first with the `diaglookup` probe | diagnostics arrival generations |

## Setup
- Worktree `/home/thragg/nsh/scode-wt-w38-fix-lsp` on branch `opt/w38-fix-lsp` off `feat/root-core` (already created, clean).
  Every shell: `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"; export CARGO_TARGET_DIR=$HOME/cache/w38-fix-lsp-target; export TMPDIR=$HOME/cache/tmp; export CARGO_BUILD_JOBS=5`.
  `--release` for every number. Never `/tmp`. No subagents. No `unsafe`. Stable toolchain.
- Scope: ``crates/scode-lsp/**`` plus `research/notes/w38-fix-lsp.md`. No `docs/`, `specs/`, root `Cargo.toml` pins (a new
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

## Report — `research/notes/w38-fix-lsp.md` (≤ 80 lines)
Header table; findings table (row → fix file:line → test file:line → red assertion quoted → before/after
numbers with load → guard suites run); harness before/after per row; fuzz numbers; workspace totals;
**For the owner** (exact amendment texts: budgets moved, PRD/ADR lines); Disagreements.
Commits on `opt/w38-fix-lsp`: `perf(<crate>): …` (code + tests), `docs(notes): w38-fix-lsp`. `git status` clean at the
end; do not merge, push, or touch other worktrees. Finish with exactly
`hc send t5g 'w38-fix-lsp: DONE <n_fixed>/<n_reverted> <headline: biggest reproduced gain>'` — then stop.
