# W79 — close W78-01 (medium) and W78-02 (low)

| | |
|---|---|
| Status | active |
| Owner | w79-fix agent (orchestrator t5g) |
| Last updated | 2026-12-19 |
| Depends on | `research/notes/w78-review-app.md` (+ `research/probes/w78-review-app/`), `research/notes/w77-fix.md`, `crates/scode-app/src/{poll,project,state}.rs` |

## Decisions
- **Invariant: one open document per path, always.** An explicit rename whose destination is the path of
  another open document never re-paths the source onto it. The source surfaces as an unexplained removal
  (`DeletedOnDisk` + `RescanNeeded` + `MoveCandidates [to]`); the destination document is re-observed
  (`ChangedOnDisk` reload/conflict as for any replaced file). `follow_move(doc, to)` onto a path with an open
  document: allowed only when that other document is **clean** (it is closed first, `DocumentClosed` emitted,
  then the follow proceeds); when it is dirty → `Err(Conflict)` with a message naming the blocking document.
  Same rules when the destination document appears between two chunks of a batch.
- **An answered removal stays answered.** Prompt state (`KeepMine`/`Dismissed`/`Held`) survives a re-path that
  carries an already-deleted document (ancestor folder rename, chain); no first offer, no `RescanNeeded` for
  it. Only a genuinely new deletion (file came back and was removed again) offers again.

## Rows
| row | finding | fix | red-first |
|---|---|---|---|
| R-01 | W78-01 two documents on one path | `apply_rename`: if any open document other than the source already lives at `to` (or a chain carries one there), the source is not re-pathed; surface per the decision; destination re-observed. `follow_move` close-if-clean rule. `process`/`find` never return an arbitrary one of two (assert the invariant in debug and in a property test over random rename batches) | `w78c-a-rename-onto-an-open-document-both-open-leaves-one-document-per-path` (+ the real-watcher and between-chunks variants) |
| R-02 | W78-02 answered removal re-offered | `repath_doc_state` keeps `move_prompt` for a document that is already deleted; the missing loop treats it as re-offer, not first | `w78e-an-answered-removal-keepmine-is-not-offered-again-by-an-ancestor-folder-rename` |

## Guard set
All probe groups (main, w58, w60, w62, w64, w66, w71–w78) green; `cargo test --workspace` at the HEAD total
(1 041) + new, 0 failed; `--ignored`; clippy; fmt; TLC 5/5; fuzz canonical + extended ≥ 120 s + trials 30–43, 0
violations.

## Rules
- Worktree `../scode-wt-w79-fix` on `opt/w79-fix` from `feat/root-core` HEAD; `export TMPDIR=$HOME/cache/tmp CARGO_TARGET_DIR=$HOME/cache/w79-fix-target PATH=$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH`; wait for >= 3 GiB free before cargo; `CARGO_BUILD_JOBS=3`; never two cargo builds at once; never `/tmp`; red proofs in a separate target dir.
- No `docs/` or `specs/` edits. No subagents. `#![forbid(unsafe_code)]`, `#![deny(missing_docs)]`, no panics on public input; zero comments except lint-required docs and single `why:` lines.

## Deliverable
`research/notes/w79-fix.md` (red quotes per row). Commit on `opt/w79-fix`; then exactly:
`hc send t5g 'w79-fix: DONE <n_rows>/<n_reverted> <headline>'`.
