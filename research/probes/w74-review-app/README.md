# w74-review-app — confirmation audit of scode-app after W73

Reviewer probe for `research/notes/w74-review-app.md` (brief `research/briefs/W74-review-app.md`; read-only on
`crates/**`, `docs/**`, `specs/**`). Harness copied from `research/probes/w73-fix/` (same seams, same binary
`w55-review-app-probe`, same W72/W73 groups) plus `probe/src/w74.rs`, the W74 attack group (feature `w71`),
and `seam-src/w74_seam.rs` (hooking `FileSystem`: a one-shot action before a `read`, a one-shot `read_range`
failure; `before_read_save` saves a document from inside the unlocked batch read).

| path | what |
|---|---|
| `probe/` | reviewer probe + `src/w74.rs` (W74 group: `w74a` cookie pairing, `w74b` batch units, `w74c` backup predicate, `w74d` scan + unlocked-window races, `w74e` single-file retarget) |
| `seam-src/w55_seam.rs`, `seam-src/w74_seam.rs` | app seam additions (W72/W73 ones unchanged + the W74 hook file) |
| `run.sh <group>…` | rebuilds the seams from HEAD, builds the probe (`--features w71`), runs the groups; `NOBUILD=1` reuses the binary; logs `logs/probe-<group>.txt` |
| `red-proof.sh <base-rev> <group>…` | scratch worktree at the base (`38fd507^1` = `f1ed6fe`) under `$HOME/cache/w74-review-app-base`, base-compatible seam by `base-transform.py`, builds the probe, runs the groups (`logs/red-<group>.txt`), then `transplant.py` + `cargo test -p scode-app --lib w74_transplant` on the base (`logs/red-unit-app.txt`); worktree removed on exit |
| `transplant.py` | appends HEAD's transplantable W73-flipped regression tests (no W73-only API) to the base `poll.rs` as `mod w74_transplant_{w60,w71,w52}_tests` |
| `guards.sh`, `fuzz.sh`, `cargo-gated.sh` | workspace tests + clippy + fmt; operation-model fuzz; every cargo call waits for no sibling cargo/rustc and ≥ 3 GiB, `CARGO_BUILD_JOBS=3`, `TMPDIR=$HOME/cache/tmp`, `CARGO_TARGET_DIR=$HOME/cache/w74-review-app-target` |
| `chain-*.sh` | sequential drivers (one cargo at a time) |
| `tla/` | repo specs + the W73 `SaveWatchMoves` amendment copy (`run.sh`, `mutate.sh`); `tla/specvscode/` adds the invariant `NoStaleConflictAfterPureMoveFollow` (the as-built R-09 outcome) to the amendment copy |
| `logs/comments-w73-diff.txt` | every comment line the W73 diff adds, classified (lint-required on an exported item / other) |

Groups: `w74 w72shapes w72mispair w72follow w72reconcile w72editor w72watcher w72spec w73 w71 w66 w64 w62 w60 w58 w54 readdir missed`.
Fixtures live under `$TMPDIR/w55-*`; the decoy case writes 6 × 64 MiB (`w55-w74d-decoys-*`).
