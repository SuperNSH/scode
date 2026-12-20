# w79-fix — probe, red proof, guards (W79: closes W78-01..02)

Fix-side copy of `research/probes/w78-review-app/` (same seams, same binary name `w55-review-app-probe`, same W54–W78
groups) plus `probe/src/w79.rs` (group `w79`, feature `w71`) and `seam-src/w79_seam.rs`. The reviewer's `w71.rs`,
`w72.rs`, `w73.rs`, `w76.rs` and `w78.rs` are the fix side's copies: every expectation the W79 decisions changed is
listed with its one-line rationale in `research/notes/w79-fix.md` ("Changed expectations").

| path | what |
|---|---|
| `probe/src/w79.rs` | `w79a` a rename onto an open document (seam and real watcher; clean, dirty, doc-less source): the source stays on its path as `DeletedOnDisk` + `MoveCandidates([to])` + one `RescanNeeded`, the destination is re-observed, one document per path; `follow_move` onto the open destination closes a clean document first (`DocumentClosed` before the follow's events) and refuses a dirty one naming it; a rename onto the path a folder rename just carried a document to; a document opened at the destination between two chunks holds the path and the chain document is offered it; swaps and three-way cycles with every document open keep each on its own file (seam and real watcher); a carry a pending rename never completes ends with one document per path; `rename_file` onto an open document is refused before anything moves; `w79b` an answered removal (KeepMine / Dismiss) stays answered through the folder rename that carries it and the file rename that names the carried path (no offer, no rescan, the consent stands), the prompt is withdrawn when the file returns at the carried path; a live offer carried by a folder rename is re-offered only when the list changes; a held prompt carried by a folder rename stays held |
| `seam-src/w79_seam.rs` | `docs_per_path`, `shared_paths`, `open_document_count`, `doc_exists` |
| `run.sh <group>…` | rebuilds the seams from this worktree's HEAD, builds the probe (`--features w71`), runs the groups; `NOBUILD=1` reuses the binary; logs `logs/probe-<group>.txt` |
| `red-proof.sh <base-rev> <tag> <group>…` | scratch worktree at the base (`$HOME/cache/w79-fix-base`, removed on exit; base = `c9168fb`, the fix's start commit), the probe built from the base's `crates/scode-app/src` + this probe's seam files in its own target dir (`$HOME/cache/w79-fix-red-target`, the W75 fingerprint hazard); `RED_UNITS=1` (default) transplants the W79 unit tests (`transplant.py`: `poll.rs` `w79_tests` → `w79_transplant`) and runs them there |
| `comments-check.py <root> <listing>` | W74-08 / W76-07: the W73-diff comment list still in the tree |
| `guards.sh`, `guards-ignored.sh`, `fuzz.sh`, `closure.sh`, `tla/`, `chain-*.sh`, `cargo-gated.sh` | workspace tests + clippy + fmt; `--ignored` (debug app + workspace, release app); operation-model fuzz (canonical 17 trials, extended 13 from trial 17, a further 14 from trial 30) with the `OneDocPerPath` check; W53 + W48 closures; TLC 5/5 on the repo specs + the W77 amendment copy + 9 mutations; every cargo call waits for no sibling cargo/rustc and ≥ 3 GiB, `CARGO_BUILD_JOBS=3`, `TMPDIR=$HOME/cache/tmp`, `CARGO_TARGET_DIR=$HOME/cache/w79-fix-target` |

Groups: `w79 w78 w77 w76 w75 w74 w72shapes w72mispair w72follow w72reconcile w72editor w72watcher w72spec w73 w71 w66 w64 w62 w60 w58 w54 readdir missed`.
Fixtures live under `$TMPDIR/w55-*`.

| script | order |
|---|---|
| `chain-red.sh` | `red-proof.sh c9168fb red w79 w78` (+ the `w79_transplant` units) |
| `chain-head.sh` | every group on the fix tree (`run.sh`) |
| `tla/chain-tla.sh` | `tla/run.sh` (TLC 5/5 + the amendment copy) then `tla/mutate.sh` (9 mutations) then `tla/specvscode/run.sh` (W77's R-08 red text: the expected violation, unchanged by W79) |
| `chain-guards.sh` | `guards.sh` → `guards-ignored.sh` → `fuzz.sh` → `closure.sh` (W53, W48) |
| `chain-all.sh` | red → head → tla → guards, logged in `logs/chain-all.txt` |
