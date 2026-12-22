# w78-review-app — confirmation audit of scode-app after W77 (probe, red proof, guards)

Reviewer-side copy of `research/probes/w77-fix/` (same seams, same binary name `w55-review-app-probe`, same W54–W77
groups) plus `probe/src/w78.rs` (group `w78`, feature `w71`) and `seam-src/w78_seam.rs`. The `w76.rs` and `w77.rs`
groups are the fix side's copies (the two W76 expectations W77 corrected are judged in the note, "Changed
expectations").

| path | what |
|---|---|
| `probe/src/w78.rs` | `w78a` the under-lock drain: a keystroke before the poll and one inside the unlocked window each applied once (`X` then `Y`, mirror 2); a source that types at every `snapshot()` call site of the drain (12 keystrokes) converges with `mirror_rev == typed`, no resync, `ChangedOnDisk`; a keystroke inside the window on unchanged bytes skips the drain and the next write still conflicts; the drain calls no `revision()` on the editor source (armed `HookedSource`, `fired=0`); `w78b` `FileChanged` for document-less renames — table through the seam (file, folder, no old path, every event kind, swap, in-order / out-of-order / folder-first chains, carry, deleted-source rename + follow, backup name, hold; one batch of five; 257-event batch split over two chunks announced once each; real watcher counts); `w78c` a rename onto another open document (`mv a.txt c.txt`, both open) and a document opened at the destination between two chunks: documents per path, who observes a later external write, the unobserved twin's save; `w78d` between the chunks of a 257-event batch: `close_document`, `follow_move` (refused), trust grant + revoke, `dismiss_move_candidates` (refused); `w78e` idempotent `deleted_on_disk` — the opposite cases (same bytes return then a second deletion raises; consented save then deletion raises; other bytes revoke KeepMine; a clean document that reloaded needs a new consent), an answered removal (`KeepMine` / `Dismiss`) re-offered by an ancestor folder rename, a deleted shared document with more keystrokes + duplicate `Removed` + `Modified` + reconcile; `w78f` realistic user names follow (22 shapes) and editor backup shapes are held (7); realistic copy names are candidates |
| `seam-src/w78_seam.rs` | `batch_in_progress`, `docs_at_path` / `first_doc_at_path` (documents sharing a path, the one `FsBatch::process` finds first), `doc_open_seq`, `pending_batch_len`, `move_prompt_state`, `project_paths` |
| `run.sh <group>…` | rebuilds the seams from this worktree's HEAD, builds the probe (`--features w71`), runs the groups; `NOBUILD=1` reuses the binary; logs `logs/probe-<group>.txt` |
| `red-proof.sh <base-rev> <tag> [group…]` | scratch worktree at the base (`$HOME/cache/w78-review-app-base`, removed on exit); the probe built from the base's `crates/scode-app/src` + this probe's seam files in its own target dir (`RED_TARGET`, default `$HOME/cache/w78-review-app-red-target`; the W75 fingerprint hazard); `UNITS=w77\|w75\|w73\|none` transplants the closing wave's regression tests (`transplant.py`, `transplant-w75.py`, `transplant-w73.py`) and runs them there; no groups = units only |
| `chain-red.sh` | W76-01..08: `bdd55d9` (= `628cd04^1`) with `w77` units + the `w78 w77 w76 w75 w74 w73` groups; W74-01..08: `301fd58` (= `cd1fa8e^1`) with the `w75` units (the probe cannot build there: the w78 seam reads `ProjectState.fs_batch`, which W75 added); W72-01..18: `f1ed6fe` (= `38fd507^1`) with the `w73` units |
| `chain-head.sh` | every group on HEAD (`w78` first) |
| `chain-rest.sh` | `guards.sh` (workspace tests, clippy, fmt) → `fuzz.sh` (canonical 17 trials, extended 13 from trial 17, 14 from trial 30, 20 from trial 44) → `red-fuzz.sh bdd55d9 14 30` |
| `comments-check.py <root> <listing>` | W74-08 / W76-07: the W73-diff comment list still in the tree |
| `cargo-gated.sh` | every cargo call waits for no sibling cargo/rustc and ≥ 3 GiB, `CARGO_BUILD_JOBS=3`, `TMPDIR=$HOME/cache/tmp`, `CARGO_TARGET_DIR=$HOME/cache/w78-review-app-target` |
| `tla/`, `fuzz/` | copies of the fix side's (repo specs + the W77 amendment `SaveWatchMoves` with its 9 mutations; the operation-model fuzz) |

Groups: `w78 w77 w76 w75 w74 w72shapes w72mispair w72follow w72reconcile w72editor w72watcher w72spec w73 w71 w66 w64 w62 w60 w58 w54 readdir missed`.
Fixtures live under `$TMPDIR/w55-*`.
