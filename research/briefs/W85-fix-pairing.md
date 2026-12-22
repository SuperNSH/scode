# W85 — close W84-01..06 (low): chronological contested renames, detached losers, nested-folder continuations

| | |
|---|---|
| Status | active |
| Owner | w85-fix agent (orchestrator t5g) |
| Last updated | 2026-12-19 |
| Depends on | `research/notes/w84-review-app.md` (+ `research/probes/w84-review-app/`), `research/notes/w83-fix.md`, `crates/scode-app/src/poll.rs`, `crates/scode-app/src/project.rs` |

## Decisions
1. **Chronology rules; only true dependencies defer.** A rename is deferred only when its `from` equals a pending
   rename's `to` (it needs that rename's result) or it is a link of a closed chain. Paths merely crossing or being
   nested (`sub/inner → x`, then `sub → sub2`) is **not** a dependency: nested folder renames apply in batch
   order so the inner documents land on `x/…`.
2. **No document ever shares a path — not even transiently.** A loser of `release_collisions` with no free
   origin is **detached**: it keeps its text as a pathless (untitled-style) document, its former path recorded
   as `detached_origin`, a `DocumentDetached { doc, origin }` event is emitted once, and it is dirty (so closing
   prompts / saving needs Save As). Nothing heals, carries, re-offers or observes it; `open_document(p)` at the
   former path is the keeper.
3. **Continuation and re-evaluation are to a fixpoint.** A document carried by a rename is continued by a
   later rename of any ancestor of its *current* path; after the admission decisions (chains/blocked) the
   settle pass re-runs until no document moves, so nothing is evaluated against pre-swap positions.

## Rows
| row | finding | fix | red-first |
|---|---|---|---|
| R-01 | W84-01 chronology inverted for nested folder renames | `contested_renames` narrowed per decision 1; `settle_order` chronological except closed chains | `w84…nested…inner…` probes; the permutation property test stays green (landing independent of order) **and** the chronological nested case lands on `x/…` |
| R-02 | W84-02/03/04 loser under keeper | Detach per decision 2 (replaces W79b R-02's "deleted in place"); remove the `held` guards that existed only for that state; `rename_file` cannot carry it; `open_document` returns the keeper; `close_document(keeper)` leaves nothing to observe | the reviewer's `w84…loser…`/`…keeper…` probes + `open_document` after keeper close = fresh open of the file |
| R-03 | W84-05 file into a renamed folder | `rename_candidates` continuation per decision 3 (ancestor of the current path after earlier carries) | `w84…moved-into-a-folder-then-folder-renamed…` |
| R-04 | W84-06 rename inside a folder whose swap is pending | settle pass to a fixpoint after admission decisions | `w84…rename-inside-a-swapped-folder…` |

## Guard set
All probe groups (main … w84) green (list changed expectations with one-line rationales — the detach changes
W79b/W82/W83 loser expectations); `cargo test --workspace` at the HEAD total (1 075) + new, 0 failed, twice;
`--ignored`; clippy; fmt; TLC 5/5; fuzz canonical + extended + trials 30–43 + 20, 0 violations; both
deterministic proptests 5 runs.

## Rules
- Worktree `../scode-wt-w85-fix` on `opt/w85-fix` from `feat/root-core` HEAD; `export TMPDIR=$HOME/cache/tmp CARGO_TARGET_DIR=$HOME/cache/w85-fix-target PATH=$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH`; wait for >= 3 GiB free before cargo; `CARGO_BUILD_JOBS=3`; never `/tmp`.
- No `docs/` or `specs/` edits. No subagents. `#![forbid(unsafe_code)]`, `#![deny(missing_docs)]`, no panics on public input; zero comments except lint-required docs and single `why:` lines.

## Deliverable
`research/notes/w85-fix.md` (+ UI contract line for `DocumentDetached` in `research/probes/w29-uiready/contract/LIFECYCLE-ERRORS.md` §C). Commit on `opt/w85-fix`; then exactly: `hc send t5g 'w85-fix: DONE <n_rows>/<n_reverted> <headline>'`.
