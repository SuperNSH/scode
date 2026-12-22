# W83 — close W82-01 and W82-02 (low)

| | |
|---|---|
| Status | active |
| Owner | w83-fix agent (orchestrator t5g) |
| Last updated | 2026-12-19 |
| Depends on | `research/notes/w82-review-app.md` (+ `research/probes/w82-review-app/`), `research/notes/w79b-fix.md`, `crates/scode-app/src/poll.rs` (`blocked_cycle`, `admit_cycle`, `settle_renames`, `mark_gone_in_place`, `reconcile_moves`), `crates/scode-app/src/project.rs` (`open_document_locked_inner`) |

## Rows
| row | finding | fix | red-first |
|---|---|---|---|
| R-01 | W82-01 chain search not a complete DFS | `blocked_cycle`: a proper iterative DFS with an `on_path` set that grows and shrinks with the stack; a cross edge to a node already `on_path` but not on the current path (or already fully explored) is skipped, not fatal; admission is order-independent (sort roots deterministically; every closed chain in the batch is admitted regardless of `renames` order). Property test: for random batches, permuting the order of the batch's renames yields the same final placement | the reviewer's `w82…cross-edge…` probe + the permutation property (red: the swap after the double-root is not admitted) |
| R-02 | W82-02 loser state unstable under reconcile | A loser marked deleted-in-place while a live keeper holds its path is **not healed** by `reconcile_moves`/`surface_missing` while the keeper holds the path (skip documents whose path is held by a live document), and `open_document` at that path returns the **keeper** deterministically (the live document whose file is at the path; never the loser); `open_document` never returns a deleted-in-place loser while a live document exists at the path | the reviewer's `w82…release…reconcile…` probe + `open_document` determinism over 16 projects |

## Guard set
All probe groups (main … w82) green; `cargo test --workspace` at the HEAD total (1 068) + new, 0 failed, twice;
`--ignored`; clippy; fmt; TLC 5/5; fuzz canonical + extended + trials 30–43 + 20, 0 violations; the
deterministic property test 5 runs.

## Rules
- Worktree `../scode-wt-w83-fix` on `opt/w83-fix` from `feat/root-core` HEAD; `export TMPDIR=$HOME/cache/tmp CARGO_TARGET_DIR=$HOME/cache/w83-fix-target PATH=$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH`; wait for >= 3 GiB free before cargo; `CARGO_BUILD_JOBS=3`; never `/tmp`.
- No `docs/` or `specs/` edits. No subagents. `#![forbid(unsafe_code)]`, `#![deny(missing_docs)]`, no panics on public input; zero comments except lint-required docs and single `why:` lines.

## Deliverable
`research/notes/w83-fix.md`. Commit on `opt/w83-fix`; then exactly: `hc send t5g 'w83-fix: DONE <n_rows>/<n_reverted> <headline>'`.
