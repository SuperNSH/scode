# W79b — one-document-per-path look-ahead must resolve blocking to a fixpoint (failing property case)

| | |
|---|---|
| Status | active |
| Owner | w79b-fix agent (orchestrator t5g) |
| Last updated | 2026-12-19 |
| Depends on | `research/notes/w79-fix.md`, `crates/scode-app/src/poll.rs` (`apply_rename`, `release_collisions`, `plan`'s `debug_assert`), `research/probes/w79b/proptest-regressions-poll.txt` |

## Red (verified on the merged HEAD `aa128b4`, orchestrator's clean target)
`poll::w79_tests::w79_random_rename_batches_keep_one_document_per_path` panics:
`two documents of one project share a path after the batch` — minimal failing input (proptest, after shrinking):
`open_mask = 60, ops = [Rename(5, 3), Rename(4, 5), Rename(5, 2)], chunked = false, lead = 16995774381261906415`
(files 2, 3, 4, 5 open). Diagnosis: the pending-rename look-ahead admits `4→5` because `5→2` is expected to
vacate 5, but `5→2` is itself blocked (2 is occupied by an open document), so the document at 5 stays and 4 is
carried onto it. A one-step look-ahead is unsound; blocking must propagate through the whole chain.

## Rows
| row | fix | red-first |
|---|---|---|
| R-01 | Compute the batch's final placement as a **fixpoint with blocking**: iterate the explicit renames until no change; a carry onto an occupied path is admitted only when the occupant's *settled* position is elsewhere (occupant carried by an admitted rename, or the occupant is not part of the batch and closes via the explicit `follow_move` rule — never automatically); blocked carries propagate (a blocked rename vacates nothing). Release "broken promises" at batch end as W79 does. Keep `debug_assert` + make the property test **deterministic**: fixed seeds (proptest `TestRunner::new_with_rng` ChaCha deterministic + the persisted regression case from `research/probes/w79b/proptest-regressions-poll.txt` copied into `crates/scode-app/proptest-regressions/poll.txt` so it is pinned) and 1 000 cases | the minimal case above red at `aa128b4`, green after; `cargo test -p scode-app w79` 20 times in a row green |
| R-02 | Harden `release_collisions` + `shared_document_path`: if two documents ever share a path after a batch (defensive), resolve deterministically (the document whose file exists at that path keeps it; the other becomes `DeletedOnDisk` + candidates) instead of panicking — `debug_assert` may stay as the detector | unit test injecting the collision through the seam |

## Guard set
All probe groups (main, w58, w60, w62, w64, w66, w71–w79) green; `cargo test --workspace` at the HEAD total
(1 054) + new, 0 failed, run **twice**; `--ignored`; clippy; fmt; TLC 5/5; fuzz canonical + extended + trials 30–43,
0 violations.

## Rules
- Worktree `../scode-wt-w79b-fix` on `opt/w79b-fix` from `feat/root-core` HEAD (`aa128b4`); `export TMPDIR=$HOME/cache/tmp CARGO_TARGET_DIR=$HOME/cache/w79b-fix-target PATH=$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH`; wait for >= 3 GiB free before cargo; `CARGO_BUILD_JOBS=3`; never `/tmp`.
- No `docs/` or `specs/` edits. No subagents. `#![forbid(unsafe_code)]`, `#![deny(missing_docs)]`, no panics on public input; zero comments except lint-required docs and single `why:` lines.

## Deliverable
`research/notes/w79b-fix.md`. Commit on `opt/w79b-fix`; then exactly: `hc send t5g 'w79b-fix: DONE <n_rows>/<n_reverted> <headline>'`.
