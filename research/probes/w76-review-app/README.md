# w76-review-app — confirmation audit of scode-app after W75 (probe, red proof, guards)

Reviewer-side copy of `research/probes/w75-fix/` (same seams, same binary name `w55-review-app-probe`, same W54–W75
groups) plus `probe/src/w76.rs` (group `w76`, feature `w71`) and `seam-src/w76_seam.rs`.

| path | what |
|---|---|
| `probe/src/w76.rs` | `w76a` stamp window (edit, shared keystroke, `follow_move`, close+reopen, Reload, trust change, project close inside the unlocked batch window); `w76b` whole-batch `FsBatch` (257-event batch with a call between the two chunks, duplicate candidates, 382-event sweep with the chunk boundary moved through a swap and three chains for lead 254..=262, 520 events over three chunks); `w76c` rename fixpoint (4-step chain in order and reversed, folder chain meeting a swap, file and folder 3-cycles, rename-back with and without cookies, 402 renames timing, doc-less rename announcement through the seam and the real watcher); `w76d` cookie-less halves (translate table + end to end); `w76e` JetBrains shapes (depth 3, directory shapes, bare `.jb_old/`, false positives, candidate exclusion); `w76f` backup predicate table, dated extension-less names, copy-only backups, Emacs backup-directory candidate |
| `seam-src/w76_seam.rs` | `FsHook76`: one-shot `FnOnce(&App)` actions armed on the next `read`, `read_dir_bounded` or `metadata` of a path; fired only when the state lock is free (`try_lock`), counted in `fired`/`skipped`; holds a `Weak<App>` (a strong `Arc` to `AppState` from inside `state.fs` is a cycle that leaks every dropped project's inotify instances until the 128-instance limit — seen once as "watcher never installed") |
| `run.sh <group>…` | rebuilds the seams from this worktree's HEAD, builds the probe (`--features w71`), runs the groups; `NOBUILD=1` reuses the binary; logs `logs/probe-<group>.txt` |
| `red-proof.sh <base-rev> <tag> <group>…` | scratch worktree at the base (`$HOME/cache/w76-review-app-base`, removed on exit), probe built from the base's `crates/scode-app/src` + this probe's seam files; `UNITS=1` also transplants the W75 unit tests (`transplant.py`) and runs them there |
| `red-units-w73.sh [rev] [tag]` | the W72 findings' own red proof: worktree at `38fd507^1` = `f1ed6fe`, W74's `transplant-w73.py` (8 W73 regression tests), `cargo test -p scode-app --lib w74_transplant` |
| `comments-check-w76.py <root> <listing>` | W74-08's list re-classified: gone / on an exported `pub` item (`missing_docs` applies) / on a `pub(crate)` item (it does not) |
| `red-fuzz.sh <rev> <trials> <start>` | the operation-model fuzz built and run against a scratch worktree (`$HOME/cache/w76-review-app-base-fuzz`, removed on exit) |
| `guards.sh`, `fuzz.sh`, `chain-*.sh`, `cargo-gated.sh` | workspace tests + clippy + fmt; operation-model fuzz (canonical 17 trials, extended 13 from trial 17, a further 14 from trial 30); every cargo call waits for no sibling cargo/rustc and ≥ 3 GiB, `CARGO_BUILD_JOBS=3`, `TMPDIR=$HOME/cache/tmp`, `CARGO_TARGET_DIR=$HOME/cache/w76-review-app-target` |

Probe-only caveat: a manually queued rename batch coexists with the project's live watcher, which re-delivers the same
renames about 75 ms later; replaying a swap or a rotation onto the already swapped documents swaps them back. That is an
artifact of the double delivery (the real pipeline delivers each rename once; `w72-swap-through-temp-…-real{false,true}`
covers it), so the swap and rotation checks read the state right after the queued batch and close the project before the
echo. The stamp-window and chain checks keep the echo in their assertions.

Groups: `w76 w75 w74 w72shapes w72mispair w72follow w72reconcile w72editor w72watcher w72spec w73 w71 w66 w64 w62 w60 w58 w54 readdir missed`.
Fixtures live under `$TMPDIR/w55-*`.
