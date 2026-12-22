# W67 — feature-parity matrix: every PRD/UI-contract requirement → core API → test

| | |
|---|---|
| Status | active |
| Owner | w67-parity agent (orchestrator t5g) |
| Last updated | 2026-12-17 |
| Depends on | `research/probes/w29-uiready/contract/{CAPABILITY-MATRIX,DTO-AUDIT,LIFECYCLE-ERRORS}.md`, `research/notes/w29-uiready.md`, `research/notes/w32-gap-app.md`, `research/notes/w32b-gap-app.md` |

## Goal
The owner's requirement: *every feature 100% implemented so only the UI remains to connect*. Produce the
definitive matrix and close every gap you find. Nothing is "assumed implemented" — every row needs the core
symbol and the test that exercises it.

## Method
1. **Enumerate requirements**: `docs/prd/040-editor-substrate.md`, `050-syntax-intel.md`, `060-lsp.md`,
   `090-workspace-io.md`, `100-performance.md` (budgets → the bench row that measures each),
   `120-testing-and-tla.md`, plus every API named in the three W29 contract documents and every gap closed in
   W32/W32b. One row per requirement; deduplicate.
2. **Map**: for each row cite the public symbol (`crates/<crate>/src/<file>.rs:<line>`) and the test
   (`crates/<crate>/tests/<file>.rs::<name>` or `src` unit test) that proves it. Run those tests.
3. **Grade**: IMPLEMENTED (symbol + green test) / PARTIAL (symbol exists, a listed PRD behaviour is missing) /
   MISSING / NOT-APPLICABLE (UI-only, say why).
4. **Close gaps**: every PARTIAL/MISSING row that is not UI-only gets implemented in this wave, red-first
   (failing test quoted on pre-fix code), with the DTO shape the W29 contract prescribes. If a row needs an
   owner decision (budget, policy), do not guess — list it under "Owner decisions" with the options.

## Rules
- Worktree `../scode-wt-w67-parity` on `opt/w67-parity`; branch from `feat/root-core` HEAD.
- `export TMPDIR=$HOME/cache/tmp CARGO_TARGET_DIR=$HOME/cache/w67-parity-target PATH=$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH` in every shell; wait for >= 3 GiB free before cargo; `CARGO_BUILD_JOBS=3`; never two cargo builds at once; never `/tmp`.
- No `docs/` or `specs/` edits; owner amendments as text in the note. No subagents.
- Public input never panics; `ScodeResult<T>`; `#![forbid(unsafe_code)]`; `#![deny(missing_docs)]`.

## Deliverable
`research/notes/w67-parity.md`: the matrix (one table per PRD chapter), counts per grade, the gap rows you
closed (with red-first quotes), the UI-only rows, owner decisions. Commit on `opt/w67-parity`; then exactly:
`hc send t5g 'w67-parity: DONE <n_implemented>/<n_partial_closed> <counts> <headline>'`.
