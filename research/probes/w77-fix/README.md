# w77-fix — probe, red proof, guards (W77: closes W76-01..08)

Fix-side copy of `research/probes/w76-review-app/` (same seams, same binary name `w55-review-app-probe`, same W54–W76
groups) plus `probe/src/w77.rs` (group `w77`, feature `w71`) and `seam-src/w77_seam.rs`. The reviewer's `w76.rs` is
byte-identical except two expectations (`diff research/probes/w76-review-app/probe/src/w76.rs research/probes/w77-fix/probe/src/w76.rs`),
each changed with a one-line rationale in `research/notes/w77-fix.md` ("Changed expectations").

| path | what |
|---|---|
| `probe/src/w77.rs` | `w77a` the shared keystroke inside the unlocked window (before an external write, before a removal): the file state records the buffer dirty, the `Conflict` event and `file_state` agree, the save needs KeepMine; `w77b` doc-less renames (seam batch: files, a folder, a rename-back; real watcher); `w77c` a `reconcile_moves` / `surface_missing_docs` call between the two chunks of a 257-event batch emits nothing and chunk 2 still carries the chain document; `w77d` a deleted document both touched and re-offered by one batch: one scan, each candidate once (list changed: one offer; list unchanged: no event); `w77e` bare `.jb_old`/`.jb_tmp`/`___jb_old___`/`___jb_tmp___` components hold (directory shapes), near misses follow; `w77f` Emacs `backup-directory-alist` shapes are never candidates and `follow_move` refuses them; `w77g` a recorded KeepMine survives a duplicate `Removed`, a `Modified` at the deleted path, a folder rename that carries the document, and a reconcile pass |
| `seam-src/w77_seam.rs` | `queued_events_len` (events waiting in `state.events`), `surface_missing` (calls `poll::surface_missing_docs` under the lock) |
| `run.sh <group>…` | rebuilds the seams from this worktree's HEAD, builds the probe (`--features w71`), runs the groups; `NOBUILD=1` reuses the binary; logs `logs/probe-<group>.txt` |
| `red-proof.sh <base-rev> <tag> <group>…` | scratch worktree at the base (`$HOME/cache/w77-fix-base`, removed on exit; base = `bdd55d9`, the fix's start commit), the probe built from the base's `crates/scode-app/src` + this probe's seam files in its own target dir (`$HOME/cache/w77-fix-red-target`, the W75 fingerprint hazard); `RED_UNITS=1` (default) transplants the W77 unit tests (`transplant.py`: `poll.rs` and `save.rs` `w77_tests` → `w77_transplant`) and runs them there; the comments check and the amendment text grep on the base |
| `comments-check.py <root> <listing>` | W74-08/W76-07: the W73-diff comment list still in the tree; a `///` block is required only on a bare `pub` item (`pub(\(\w+\))?\s` detects the item, `pub\((crate|super|in …)\)` is not exported); exit 1 while a listed line survives elsewhere |
| `transplant.py <fix-root> <base-root>` | appends the fix tree's `w77_tests` modules to the base's `poll.rs` / `save.rs` as `w77_transplant` |
| `guards.sh`, `fuzz.sh`, `closure.sh`, `tla/`, `chain-*.sh`, `cargo-gated.sh` | workspace tests + clippy + fmt; operation-model fuzz (canonical 17 trials, extended 13 from trial 17, a further 14 from trial 30); W53 + W48 closures; TLC 5/5 on the repo specs + the W77 amendment copy + 9 mutations; every cargo call waits for no sibling cargo/rustc and ≥ 3 GiB, `CARGO_BUILD_JOBS=3`, `TMPDIR=$HOME/cache/tmp`, `CARGO_TARGET_DIR=$HOME/cache/w77-fix-target` |

Groups: `w77 w76 w75 w74 w72shapes w72mispair w72follow w72reconcile w72editor w72watcher w72spec w73 w71 w66 w64 w62 w60 w58 w54 readdir missed`.
Fixtures live under `$TMPDIR/w55-*`.

| script | order |
|---|---|
| `chain-red.sh` | `red-proof.sh bdd55d9 red w77 w76` (+ units, comments, amendment grep) |
| `chain-head.sh` | every group on the fix tree (`run.sh`) |
| `tla/chain-tla.sh` | `tla/run.sh` (TLC) then `tla/mutate.sh` |
| `chain-guards.sh` | `guards.sh` (workspace tests, clippy, fmt) → `fuzz.sh` (canonical, extended, 30–43) → `closure.sh` (W53, W48) |
| `chain-all.sh` | red → head → tla → guards, logged in `logs/chain-all.txt` |
