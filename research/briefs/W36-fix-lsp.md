# W30 — fix brief `w36-fix-lsp`: implement the measured opportunities of ``research/notes/w35-review-lsp-doc.md` (+ `research/probes/w35-review-lsp-doc/`), `research/notes/w34-fix-lsp.md`` in ``crates/scode-lsp/**``

| | |
|---|---|
| Status | active |
| Owner | orchestrator (terminal t5g) |
| Last updated | 2026-12-16 |
| Depends on | ``research/notes/w35-review-lsp-doc.md` (+ `research/probes/w35-review-lsp-doc/`), `research/notes/w34-fix-lsp.md`` and their probes under `research/probes/w29-*/`, `AGENTS.md`, `docs/project-structure.md`, `research/notes/ROOT-CORE-SUMMARY.md` |

## Context
W29 measured every hot path with probes (numbers in the reports; nothing there is an estimate unless labeled).
You implement exactly the rows listed below **with proof**, in an isolated worktree. This is still the
correctness-first project: a perf change that weakens an invariant is a revert, not a fix.

## Rows
| row | finding (`research/notes/w35-review-lsp-doc.md`) | fix | must keep / red-first |
|---|---|---|---|
| R1 | W35-01 HIGH — `did_rename_files` ignores `rename_uri` Err yet repoints `uri_map` (`client.rs:2256,2259`): refused rename → both docs silently desync (no didChange on the wire) | on `rename_uri` Err: leave `uri_map` untouched and return `Err`; only a successful rename repoints; red-first with the reviewer's `renameconflict` probe as a test (both docs must keep sending didChange) | LspSync text invariant; the rename/didRenameFiles tests |
| R2 | W35-02 MEDIUM — didOpen stores/sends the URI verbatim while the typed didChange serializes the normalized `Url` → parseable non-canonical URIs mismatch (`file:///my file.rs`, `/a/../b.rs`, `FILE://`) | normalize once at `did_open`: store the parsed `Url` as the document's canonical URI and send its string for didOpen, didChange and didClose alike (a parseable URI at open can always be serialized, so the verbatim fallback only covers non-parseable paths, which W34 now refuses at open); red-first with the reviewer's `canonical` probe | wire consistency across the three notifications; the W10 concurrent fuzz + text-oracle fuzz |
| R3 | W35-03 MEDIUM — the rename path never validates the new URI (`sync.rs:632`, `client.rs:2230`) | `rename_uri` validates exactly like `did_open` (Err + `E_LSP` detail on an unparseable target; nothing mutated); red-first with the `rename-sync`/`renameclient` probes | same |
| R4 | W35-04 MEDIUM — `o7` ratio ≥ 1.05 flakes (distributions overlap) | drop the o7 ratio assertion (keep its allocation assertion, which is deterministic); keep o6's ratio (stable 1.76–1.97×); 5 release runs green | no flaky assertions remain in the file |

## Setup
- Worktree `/home/thragg/nsh/scode-wt-w36-fix-lsp` on branch `opt/w36-fix-lsp` off `feat/root-core` (already created, clean).
  Every shell: `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"; export CARGO_TARGET_DIR=$HOME/cache/w36-fix-lsp-target; export TMPDIR=$HOME/cache/tmp; export CARGO_BUILD_JOBS=5`.
  `--release` for every number. Never `/tmp`. No subagents. No `unsafe`. Stable toolchain.
- Scope: ``crates/scode-lsp/**`` plus `research/notes/w36-fix-lsp.md`. No `docs/`, `specs/`, root `Cargo.toml` pins (a new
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

## Report — `research/notes/w36-fix-lsp.md` (≤ 80 lines)
Header table; findings table (row → fix file:line → test file:line → red assertion quoted → before/after
numbers with load → guard suites run); harness before/after per row; fuzz numbers; workspace totals;
**For the owner** (exact amendment texts: budgets moved, PRD/ADR lines); Disagreements.
Commits on `opt/w36-fix-lsp`: `perf(<crate>): …` (code + tests), `docs(notes): w36-fix-lsp`. `git status` clean at the
end; do not merge, push, or touch other worktrees. Finish with exactly
`hc send t5g 'w36-fix-lsp: DONE <n_fixed>/<n_reverted> <headline: biggest reproduced gain>'` — then stop.
