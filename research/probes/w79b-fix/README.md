# w79b-fix — probe, red proof, guards (W79b: the look-ahead resolves blocking to a fixpoint)

Fix-side copy of `research/probes/w79-fix/` (same seams, same binary name `w55-review-app-probe`, same W54–W79
groups; the W53 + W48 closures are not part of the W79b guard set and were not copied). No probe group was
added: the W79b rows are pinned by the unit tests (`poll.rs` `w79_tests` deterministic proptest + `w79b_tests`)
and the guard set is the W79 one.

| path | what |
|---|---|
| `run.sh <group>…` | rebuilds the seams from this worktree's HEAD, builds the probe (`--features w71`), runs the groups; `NOBUILD=1` reuses the binary; logs `logs/probe-<group>.txt` |
| `red-proof.sh [base-rev] [tag]` | scratch worktree at the base (`$HOME/cache/w79b-fix-base`, removed on exit; base = `aa128b4`, the fix's start commit = the merged W79 HEAD), the pinned proptest regression file copied into it, the fix tree's `w79_tests` and `w79b_tests` transplanted (`transplant.py`: → `w79_transplant`, `w79b_transplant`) and run there in their own target dir (`$HOME/cache/w79b-fix-red-target`, the W75 fingerprint hazard) |
| `comments-check.py <root> <listing>` | W74-08 / W76-07: the W73-diff comment list still in the tree |
| `guards.sh`, `guards-ignored.sh`, `fuzz.sh`, `tla/`, `chain-*.sh`, `cargo-gated.sh` | workspace tests + clippy + fmt; `--ignored` (debug app + workspace, release app); operation-model fuzz (canonical 17 trials, extended 13 from trial 17, a further 14 from trial 30) with the `OneDocPerPath` check; TLC 5/5 on the repo specs + the W77 amendment copy + 9 mutations; every cargo call waits for no sibling cargo/rustc and ≥ 3 GiB, `CARGO_BUILD_JOBS=3`, `TMPDIR=$HOME/cache/tmp`, `CARGO_TARGET_DIR=$HOME/cache/w79b-fix-target` |

Groups: `w79 w78 w77 w76 w75 w74 w72shapes w72mispair w72follow w72reconcile w72editor w72watcher w72spec w73 w71 w66 w64 w62 w60 w58 w54 readdir missed`.
Fixtures live under `$TMPDIR/w55-*`.

| script | order |
|---|---|
| `chain-red.sh` | `red-proof.sh aa128b4 red` (the transplanted units) |
| `chain-head.sh` | every group on the fix tree (`run.sh`) |
| `tla/chain-tla.sh` | `tla/run.sh` (TLC 5/5 + the amendment copy) then `tla/mutate.sh` (9 mutations) then `tla/specvscode/run.sh` (W77's R-08 red text: the expected violation) |
| `twenty.sh` | `cargo test -p scode-app --lib w79` 20 times in a row (`logs/unit-w79-twenty.txt`) |
| `chain-guards.sh` | `guards.sh` → `guards-ignored.sh` → `fuzz.sh` → `twenty.sh` |
| `chain-verify.sh` | head → tla → guards → a second workspace run → `--ignored` → fuzz → twenty → comments check, logged in `logs/chain-verify.txt` |
| `chain-all.sh` | red → head → tla → guards, logged in `logs/chain-all.txt` |
