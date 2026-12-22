# w81-fix — probe, red proof, guards (W81: in-IDE folder rename keeps the prompt of a deleted document; the `willRenameFiles` window)

Fix-side copy of `research/probes/w80-review-app/` (same seams incl. `w80_seam.rs`, same binary name
`w55-review-app-probe`, same W54–W80 groups, the fake slow-`willRename` server `willrename_slow.py`). No probe group was
added; one expectation of the reviewer's `w80b` group is corrected (below): `diff -rq research/probes/w80-review-app/probe
research/probes/w81-fix/probe` reports only `src/w80.rs` (3 lines); `seam-src/`, `fuzz/`, `tla/` are byte-identical. The
W81 rows are pinned by the unit tests (`project.rs` `w81_tests`) and the guard set is the W80 one. The W53 + W48 closures
are not part of the W81 guard set and were not copied.

Changed expectation (`probe/src/w80.rs`, `rename_file_carry`, third check `w80b-a-{answer}-removal-carried-by-rename-file-then-by-a-watcher-folder-rename-is-not-offered-again`):
`rescans_in(&out)` for the `live` answer is 1 (the reviewer wrote 0). A carried live offer is re-observed at its destination
(`Touch::Observe`) and the missing loop emits one `RescanNeeded` for a live offer under observation (W79's rule
`held || (live && observe) || !key_current`), exactly as a watcher-only carry does at HEAD: the reviewer's own echo check
expects 1 for `live` and its held twin expects 1, and `w81_a_watcher_folder_rename_that_carries_a_live_offer_or_a_held_prompt_reobserves_it_with_one_rescan`
(characterization, green on both trees) pins the watcher-only sequence. The check's subject — no second offer — holds
(`offers_in == 0`).

| path | what |
|---|---|
| `run.sh <group>…` | rebuilds the seams from this worktree's `crates/scode-app/src`, builds the probe (`--features w71`), runs the groups; `NOBUILD=1` reuses the binary; logs `logs/probe-<group>.txt` |
| `red-proof.sh <base-rev> <tag> [group…]` | scratch worktree at the base (`$HOME/cache/w81-fix-base`, removed on exit; base = `79ffb6c` = `feat/root-core` HEAD = the fix's start commit), this probe copied into it so its relative path dependencies resolve to the base's crates, the seam = the base's `crates/scode-app/src` + this probe's seam files, built and run in its own target dir (`RED_TARGET`, the W75 fingerprint hazard) |
| `red-proof.sh … ` with `UNITS=w81` | `transplant.py`: the fix tree's `w81_tests` (project.rs) appended to the base file as `w81_transplant`, and the fix tree's mock server (`crates/scode-lsp/src/mock_server.rs`: test support, the `SCODE_MOCK_WILLRENAME_MS` delay before the `willRenameFiles` reply) copied over the base's so the slow-willRename tests have their harness — the app code under test stays the base's; then `cargo test -p scode-app --lib w81_transplant` there |
| `cargo-gated.sh` | every cargo call waits for no sibling cargo/rustc and ≥ 3 GiB `MemAvailable`, `CARGO_BUILD_JOBS=3`, `TMPDIR=$HOME/cache/tmp`, `CARGO_TARGET_DIR=$HOME/cache/w81-fix-target`, rustc wrapper off |
| `guards.sh`, `guards-ignored.sh`, `fuzz.sh` | workspace tests + clippy `-D warnings` + `cargo fmt --check`; `--ignored` (debug app + workspace, release app); operation-model fuzz (canonical 17 trials, extended 13 from trial 17, 14 from trial 30, 20 from trial 44; seed 20261215) |
| `tla/` | the fix side's copy (`chain-tla.sh`: TLC 5/5 on the repo specs + the W77 amendment copy, 9 mutations, the W75 red text) |
| `comments-check.py <root> <listing>` | W74-08 / W76-07: the W73-diff comment list still in the tree |
| `willrename_slow.py` | the reviewer's fake language server (python3, recipe `rust`) advertising `willRename` and answering `workspace/willRenameFiles` after `FAKE_WILLRENAME_MS` |

| script | order |
|---|---|
| `chain-red.sh` | `red-proof.sh 79ffb6c red w80 w79 w78` (the reviewer's groups, byte-identical copy, at the base) → `UNITS=w81 red-proof.sh 79ffb6c redu` (the transplanted units); `red-proof.sh 79ffb6c red2 w80` re-ran the committed copy (corrected `live` expectation) at the base |
| `chain-head.sh` | every group on the fix tree (`w80` first) |
| `chain-verify.sh` | head → tla → guards (workspace, clippy, fmt) → a second workspace run → `--ignored` → fuzz → comments check, logged in `logs/chain-verify.txt` |
| `chain-all.sh` | red → verify, logged in `logs/chain-all.txt` |
| `chain-final.sh` | the committed tree's guards: workspace ×2 → clippy → fmt → `--ignored` (debug + release) → the ignored `rename_file` timing test in both profiles, logged in `logs/chain-final.txt` (`logs/final-*.txt`); the probe groups, TLC and fuzz read no test code, so `chain-verify.sh`'s results stand for them |

Groups: `w80 w79 w78 w77 w76 w75 w74 w72shapes w72mispair w72follow w72reconcile w72editor w72watcher w72spec w73 w71 w66 w64 w62 w60 w58 w54 readdir missed`.
Fixtures live under `$TMPDIR/w55-*`.
