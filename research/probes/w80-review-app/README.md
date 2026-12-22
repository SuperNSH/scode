# w80-review-app — final confirmation audit of scode-app after W79 (probe, red proofs, guards)

Reviewer-side copy of `research/probes/w79-fix/` (same seams, same binary name `w55-review-app-probe`, same W54–W79
groups, the fix side's corrected expectations) plus `probe/src/w80.rs` (group `w80`, feature `w71`) and
`seam-src/w80_seam.rs`.

| path | what |
|---|---|
| `probe/src/w80.rs` | `w80a` the one-open-document-per-path invariant against the look-ahead and the batch-end release: a file chain through an open document onto a blocked end with a second arrival on the released document's origin (seam, one batch; the same three renames in the first chunk of a 257-event batch; all six delivery orders; the real watcher), a pending folder rename that never vacates the path plus a second arrival (seam and real watcher, no chain the coalescer collapses), the duplicate document's save; `w80b` an answered removal (KeepMine / Dismiss / live offer / Held) carried by the in-IDE folder rename (`App::rename_file`) and then by a watcher folder rename: the prompt, the offers, the rescans, the consent; `w80c` a dirty source blocked by a rename onto an open destination (seam, real watcher; KeepMine + save afterwards), `follow_move` onto a shared editor document (clean: closed first, `DocumentClosed` first in the queue; dirty: refused naming it), `DocumentClosed` order through the real watcher, `new_file` at the path of a deleted document, `rename_file` refusals (folder onto a folder holding an open document, file onto an open document, doc-less source, onto a document deleted on disk), `rename_file` with a document opened at the target inside the `willRenameFiles` window (fake server); `w80d` end to end through the real watcher: a document carried by a folder rename, then saved by the Vim / Emacs / VS Code / JetBrains shape at the carried path, clean and dirty |
| `willrename_slow.py`, `strip-w80.py` | a fake language server (python3, recipe `rust`) that advertises `willRename` and answers `workspace/willRenameFiles` after `FAKE_WILLRENAME_MS` (the unlocked window of `App::rename_file`); the red-proof strip of the `w80` group from the base build |
| `seam-src/w80_seam.rs` | `docs_of` (handle, path, open order) |
| `run.sh <group>…` | rebuilds the seams from `ROOT` (the pinned HEAD worktree), syncs the probe there, builds (`--features w71`), runs the groups; `NOBUILD=1` reuses the binary; logs `logs/probe-<group>.txt` |
| `head-worktree.sh add\|remove` | the pinned HEAD scratch worktree `$HOME/cache/w80-review-app-head` (`d561dda` = the W79 merge's code): every build reads this tree, so a merge landing on the main checkout mid-audit cannot change the audited code and no test side effect (`proptest-regressions/`) lands in `crates/**` |
| `red-proof.sh <base-rev> <tag> [group…]` | scratch worktree at the base (`$HOME/cache/w80-review-app-base`, removed on exit); the probe built from the base's `crates/scode-app/src` + this probe's seams (the `w80` group stripped: it names `AppEvent::DocumentClosed`, which the base predates) in its own target dir (`RED_TARGET`); `UNITS=w79\|w77\|w75\|w73` transplants the closing wave's regression tests (read from the pinned HEAD worktree) and runs them there |
| `chain-red.sh` | W78-01..02 at `c9168fb` (= `aa128b4^1`): the `w79` + `w78` groups and the `w79_transplant` units; then W76-01..08 at `bdd55d9` (= `628cd04^1`, `w77` units), W74-01..08 at `301fd58` (= `cd1fa8e^1`, `w75` units), W72-01..18 at `f1ed6fe` (= `38fd507^1`, `w73` units) — units only |
| `chain-head.sh` | every group on the pinned HEAD (`w80` first) |
| `guards.sh` | `cargo test --workspace --no-fail-fast`, clippy `-D warnings`, `cargo fmt --check` on the pinned HEAD |
| `proptest-repeat.sh <n>` | the W79 one-document-per-path proptest `n` times with a fresh RNG each (the persisted failure file deleted before every run; cwd = the pinned worktree's `crates/scode-app`) |
| `fuzz.sh` | operation-model fuzz (canonical 17 trials, extended 13 from trial 17, 14 from trial 30, 20 from trial 44; seed 20261215) |
| `chain-guards.sh` | `guards.sh` → `proptest-repeat.sh 20` → `fuzz.sh` |
| `cargo-gated.sh` | every cargo call waits for no sibling cargo/rustc and ≥ 3 GiB, `CARGO_BUILD_JOBS=3`, `TMPDIR=$HOME/cache/tmp`, `CARGO_TARGET_DIR=$HOME/cache/w80-review-target` (the environment's) |
| `tla/`, `fuzz/`, `closure/`, `comments-check.py` | copies of the fix side's |

`logs/probe-w80a-repeat-{1..4}.txt`: four further runs of the `w80a` subgroup with the final binary (the real-watcher folder-promise
variant ended with two documents on `a.txt` in each).

Groups: `w80 w79 w78 w77 w76 w75 w74 w72shapes w72mispair w72follow w72reconcile w72editor w72watcher w72spec w73 w71 w66 w64 w62 w60 w58 w54 readdir missed`.
Fixtures live under `$TMPDIR/w55-*`.
