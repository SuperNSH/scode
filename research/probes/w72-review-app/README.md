# w72-review-app — confirmation audit of scode-app after W71 (explicit-only external renames)

Reviewer probe for `research/notes/w72-review-app.md` (read-only on `crates/**`, `docs/**`, `specs/**`).

| path | what |
|---|---|
| `probe/` | copy of the W71 reviewer probe (`research/probes/w71-pairing/probe`, same Cargo.lock/binary `w55-review-app-probe`) plus `src/w72.rs`, the W72 attack group (feature `w71`) |
| `seam/`, `seam-src/`, `make-seam.sh`, `make-watch-seam.sh` | `scode-app` seam = `crates/scode-app/src` at HEAD + `w55_seam.rs` (`inject`, `queue`, `move_prompt`, watcher inspectors); `watch_seam.rs` = `watch.rs` at HEAD + `convert_probe` (drives the private `convert` with synthetic debounced events) |
| `closure/` | W53 + W48 closure probes (unchanged copies of the W71 versions, already rewritten to the W71 contract) |
| `fuzz/` | operation-model fuzz (unchanged copy of the W71 version) |
| `tla/` | repo specs + the `SaveWatchMoves` amendment copy with `run.sh`/`mutate.sh` |
| `transplant.py` | red-proof helper: appends HEAD's transplantable W71 regression tests (no W71-only API) to the base worktree's `poll.rs`/`watch.rs` as `mod w72_transplant` (base-only adaptations: `process_fs_event(.., None, ..)`, `offered()` yields nothing) |
| `cargo-gated.sh` | every cargo call: waits for no sibling cargo/rustc and `MemAvailable >= 3 GiB`, `CARGO_BUILD_JOBS=3`, `TMPDIR=$HOME/cache/tmp`, `CARGO_TARGET_DIR=$HOME/cache/w72-review-app-target` |
| `guards.sh` | `cargo test --workspace --no-fail-fast`, clippy `-D warnings`, fmt |
| `run.sh <group>…` | rebuilds the seams from HEAD, builds the probe (`--features w71`), runs the groups; no argument = the main group |
| `closure.sh` | W53 + W48 closure probes against HEAD |
| `fuzz.sh` | fuzz build + canonical (trials 0–16) + extended (trials 17–29) runs |
| `red-proof.sh [root] [base-rev]` | scratch worktree at `cceff9d^1` (`d531a34`): legacy groups against the base seam, then `transplant.py` + `cargo test --lib w72_transplant`; worktree removed before exit |
| `chain1.sh`, `chain2.sh` | sequential drivers (one cargo at a time) |
| `logs/` | every run (`guards-*`, `probe-*`, `closure-*`, `fuzz-*`, `red-*`, `green-unit-*`, `tlc*`) |

W72 group filters: `w72` (all), `w72shapes`, `w72mispair`, `w72follow`, `w72reconcile`, `w72editor`, `w72watcher`, `w72spec`.
Real-watcher cases run the operation twice only where a second standalone root watcher captures the raw emission (`real_watch`); the app's own watcher sees the same operations.
Fixtures live under `$TMPDIR/w55-*` like every earlier probe; the large-file scan case writes 7 × 64 MiB (`w55-w72-scan-large-*`, deleted after the run from the shell).
