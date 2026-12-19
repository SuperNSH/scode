# w75-fix — closing W74-01..08 (probe, red proof, TLA amendment)

Fix-side probe for `research/notes/w75-fix.md` (brief `research/briefs/W75-fix-pairing.md`).
Copy of `research/probes/w74-review-app/` (same seams, same binary `w55-review-app-probe`, same
W54–W74 groups) plus `probe/src/w75.rs`, the W75 group (`w75`, feature `w71`), and
`seam-src/w75_seam.rs` (a `FileSystem` hook whose one-shot actions save a document from inside
the unlocked batch window: after the listing of a given directory, after the metadata call of a
given path; `try_lock` + `fired`/`skipped` counters so a save attempted under the lock fails the
check instead of hanging).

| path | what |
|---|---|
| `probe/src/w75.rs` | W75 group: `w75a` R-01 (a save landing after the document's own stale read during a sibling's read; a same-bytes save; a consented save during the candidate scan), `w75c` R-01 for `reconcile_moves` (save during the unlocked heal read), `w75b` R-02 + R-05 (folder-then-file chain and three-way rotation straddling the 256-event poll chunk), `w75d` R-04 (JetBrains safe write in a subdirectory) |
| `seam-src/w55_seam.rs`, `w74_seam.rs`, `w75_seam.rs` | app seam additions (W72/W73/W74 ones unchanged + the W75 hook file) |
| `run.sh <group>…` | rebuilds the seams from this worktree, builds the probe (`--features w71`), runs the groups; `NOBUILD=1` reuses the binary; logs `logs/probe-<group>.txt` |
| `red-proof.sh <base-rev> <group>…` | scratch worktree at the base (`301fd58`) under `$HOME/cache/w75-fix-base`, seam from the base's `crates/scode-app/src` + this probe's seam files (no transform: the base is the fix's start commit), builds the probe, runs the groups (`logs/red-<group>.txt`), then `transplant.py` + the transplanted unit tests on the base (`logs/red-unit-*.txt`), the R-07 grep (`logs/red-debug-grep.txt`) and the R-08 count (`logs/red-comments.txt`); worktree removed on exit |
| `transplant.py` | appends this tree's `poll.rs` `w75_tests` module to the base `poll.rs` (as `w75_transplant`) and swaps the base's cookie-pairing unit test for this tree's (R-03) version, so both run red on the pre-fix code |
| `comments-check.py`, `comments-delete.py` | R-08: every comment line of the reviewer's `logs/comments-w73-diff.txt` still in the tree, minus the `///` blocks `missing_docs` requires on exported items; the deleter removes exactly those (matched by text, so it runs after the code changes) |
| `guards.sh`, `fuzz.sh`, `closure.sh`, `cargo-gated.sh` | workspace tests + clippy + fmt + the touched crates' `--ignored` (debug) and `scode-app --release --ignored`; operation-model fuzz; W53 + W48 closures; every cargo call waits for no sibling cargo/rustc and ≥ 3 GiB, `CARGO_BUILD_JOBS=3`, `TMPDIR=$HOME/cache/tmp`, `CARGO_TARGET_DIR=$HOME/cache/w75-fix-target` |
| `chain-*.sh` | sequential drivers (one cargo at a time): `chain-red.sh` (red proof), `chain-head.sh` (every group on the fix tree), `chain-w75.sh`, `chain-rest.sh` (guards, fuzz, closures), `chain-tla.sh`, `chain-tla-all.sh` (spec-vs-code red, repo specs + amendment, mutations) |
| `tla/` | repo specs + the W75 revision of the `SaveWatchMoves` amendment (`run.sh`, `mutate.sh` with the eighth R-06 mutation); `tla/specvscode/` is the W73 text plus the `NoStaleConflictAfterPureMoveFollow` invariant — the R-06 red run |
| `logs/` | `red-*` (base), `probe-*` (fix tree), `red-unit-*`, `work-*`, `guards-*`, `fuzz-*`, `closure-*`, `tlc*`, `comments-*` |

Groups: `w75 w74 w72shapes w72mispair w72follow w72reconcile w72editor w72watcher w72spec w73 w71 w66 w64 w62 w60 w58 w54 readdir missed`.
Fixtures live under `$TMPDIR/w55-*`; the decoy case writes 6 × 64 MiB (`w55-w74d-decoys-*`).
