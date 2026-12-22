# w86-review-app — final confirmation audit of scode-app after W85 (probe, red proofs, guards)

Reviewer-side copy of `research/probes/w85-fix/` (the W84 reviewer probe with the fix side's changed
expectations: groups `w54` … `w84`, `seam-src/w55..w84_*.rs`, `fuzz/`, `tla/` byte-identical at the
start) plus this audit's own files: `probe/src/w86.rs` (group `w86`), `probe/src/w86w.rs` (group
`w86w`), `seam-src/w86_seam.rs`, `lsp_record.py` (a recording language server).

| path | what |
|---|---|
| `probe/src/w86.rs` | `w86a` chronology over a kernel + debouncer model with a content-truth oracle (every open document must land, `Clean`, where the kernel put its file; nothing offered, nothing detached, no `Conflict`, no `RescanNeeded`): 19 hand-written non-destructive histories — nested folder renames three levels deep in arrival order and as the other history, two inner folders out then the outer renamed, a file carried three times, a carry then the file itself renamed in its new folder, a file moved into a folder that is then swapped, file and folder swaps and rotations before later renames, a chain flowing into a free end, two swaps around a nested folder rename — each in one chunk and over every two- and three-chunk split of the stored batch through the real poll path (256-event chunks padded with filler `Created`s), with what the app shows between two chunks recorded; `w86b` a seeded search (96 cases) over random non-destructive kernel histories (file/folder moves to free paths, file/folder swaps through a temp name, three-file rotations; random open/dirty masks), same oracle, same splits; `w86c` the detached loser through Save As (new path; an existing file with and without overwrite; its held former path; outside the root; back onto its former path once the keeper is gone), close (Prompt / SaveAll / Discard), SaveAll and project close, features that need a file, a shared (editor-backed) detached document; `w86d` an LSP restart and a trust change with a detached document (recording server); `w86e` the real watcher: the delivery of each shape on a watcher of its own and on the app's own watcher (logged by the seam) against the model, and the landing; `w86f` after a real-watcher batch, the Vim / Emacs / VS Code / JetBrains save at the carried file, clean and dirty |
| `probe/src/w86w.rs` | the shape of `crates/scode-app/tests/w46_fix_app.rs::attack_ext_delete_clean_doc_in_renamed_folder_marks_deleted_on_disk` step by step (api rename, external rename, two folder renames, delete, KeepMine, recreate, external rename of the recreated file), with and without a pause before the last rename; compiles on the pre-W85 base too |
| `seam-src/w86_seam.rs` | `watcher_take` / `watcher_give` (the app's watcher tapped: every emission taken, recorded, queued back) and `note_batch` (appends every batch the poll loop takes to `$W86_WATCH_LOG`) |
| `make-seam.sh` | additionally patches the seam copy (never `crates/**`): the poll loop calls `note_batch`; the installer's end-of-install drain is written to the same log; `W86_TRACE` prints in `rename_candidates`, `apply_rename`, the carry step, `release_collisions`, `FsBatchWork::plan`, `surface_missing_docs`, `unexplained_removals` and the installer's final phase |
| `run.sh <group>…` | syncs the probe into the pinned HEAD worktree, rebuilds the seams from its `crates/scode-app/src`, builds the probe (`--features w71,w83`), runs the groups; `NOBUILD=1` reuses the binary; logs `logs/probe-<group>.txt` |
| `build-debug.sh` | a debug build of the probe (`$CARGO_TARGET_DIR/debug/w86-review-app-probe-debug`: the profile the workspace tests run in) |
| `head-worktree.sh add\|remove` | the pinned HEAD scratch worktree `$HOME/cache/w86-review-app-head` (`52f3bc3`) |
| `red-proof.sh <base-rev> <tag> [group…]` | scratch worktree at the base (`$HOME/cache/w86-review-app-base`, removed on exit); the probe built from the base's `crates/scode-app/src` + this probe's seams; `STRIP=w86` drops the `w86` group (bases without the detached document), `STRIP=w82` also `w84` + `w82`, `STRIP=w80` also `w80`; `FEATURES=w71` for bases before W83; `UNITS=w85` transplants the `w85_tests` (as `w85_transplant`) and runs them on the base's code, then builds the `w46_fix_app` test there and runs the timed-out test `W46_RUNS` (60) times standalone; `UNITS=w83|w81|w79b|w79|w77|w75|w73` the earlier waves' transplants |
| `chain-head.sh` | every group on the pinned HEAD (`w86`, `w86w` first) |
| `chain-guards.sh` | `guards.sh` (workspace, clippy `-D warnings`, fmt) → `proptest-repeat.sh 5` → `fuzz.sh` → `guards-ignored.sh` → `tla/chain-tla.sh` → `comments-check.py` |
| `chain-all.sh` | `chain-head.sh` → `chain-guards.sh` → `chain-red.sh` (the first pass; its guard step and red proofs were repeated by the next two after script defects, see the incidents) |
| `chain-rest.sh` | `chain-guards.sh` → `chain-red.sh` (second pass) |
| `chain-red2.sh` | red proofs with the sources each base needs: W85 at `4a4c7bd^1` = `b34a9b4` — the W84 reviewer's own probe for the `w84` / `w82` / `w80` / `w79` groups (`SRC`), the transplanted `w85_tests` + the `w46_fix_app` shape built and run 60× there (`UNITS=w85`), this audit's `w86w` on the pre-W85 seam files (`SEAMS_84=1 STRIP=groups`) —, then W83, W81, W79b, W78, W76, W74, W72 on their merge parents |
| `chain-red3.sh` | the steps `chain-red2.sh` could not finish: `w86w` at the base (first attempt: the strip level dropped the `seam84` / `seam82` re-exports `w86w` used; now `seam86::take_watcher` and `app.documents`), the W81 / W79b / W78 probe groups with `FEATURES=w71` |
| `red-proof.sh` `SRC`, `SEAMS_84`, `STRIP=groups` | `SRC` builds another probe's sources (the W84 reviewer's, whose `strip-w84.py` goes with them); `SEAMS_84=1` replaces the four seam files the W85 fix side changed by the W84 reviewer's pre-W85 copies; `STRIP=groups` drops the `w84`, `w86` and `w82` groups of this probe but keeps every seam, so `w86w` runs on a base without the detached document |
| `w86-*.txt` logs | the diagnostic runs of the w46 shape (`logs/w86w-*.txt`, `logs/w46-standalone-head.txt`, `logs/w86w-trace*-failure-*`) |

Groups: `w86 w86w w84 w82 w80 w79 w78 w77 w76 w75 w74 w72shapes w72mispair w72follow w72reconcile w72editor w72watcher w72spec w73 w71 w66 w64 w62 w60 w58 w54 readdir missed`.
Fixtures live under `$TMPDIR/w55-*` and `$TMPDIR/w86*` (`TMPDIR=$HOME/cache/tmp`).

Every cargo call goes through `cargo-gated.sh` (this audit's `flock`, then no sibling cargo/rustc and
`MemAvailable >= 3 GiB`, `CARGO_BUILD_JOBS=3`, rustc wrapper off, `CARGO_TARGET_DIR=$HOME/cache/w86-review-app-target`).
The target was hard-link warmed from the finished W85 fixer's target (same rustc 1.100.1, same
`Cargo.lock`): the registry dependencies are reused, every workspace crate is rebuilt for the
worktree path. Logs are append-only.

Incidents (probe side, all recorded with the logs the note cites): the first whole-workspace guard
run failed one test (the W46 race: `logs/guards-workspace.txt`, first block; the second run is the
last block) and the trace of that race needed a debug build of the probe plus seam-side `W86_TRACE`
prints (`logs/w86w-trace*-failure-*`, `logs/w46-standalone-head.txt`, `logs/w86w-debug-*`); heavy
tracing hid the race (0 of 80) and so did a plain fixture root (0 of 30 against 2 of 30 under a
hidden one). `chain-all.sh` ran its guard step with three scripts that were not executable and a
proptest script pointing at a stale root (`logs/chain-guards-killed-run1.txt`), and its first red
pass could not build the fix side's seam files on the pre-W85 base (`logs/first-pass/`); the two
scenarios of the seeded search were first transplanted with one document too many open (the swap's
second half then had something to carry and never stayed pending: both passed) before the open sets
of the search cases were matched; my debouncer model predicted `h.txt ← other/g.txt` for a file moved
out of a swapped folder and three separate events for a file carried three times — the real watcher
delivers otherwise (`logs/probe-w86.txt` `w86e` lines, `logs/w86e-repeat*.txt`).
