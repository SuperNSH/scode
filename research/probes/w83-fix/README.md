# w83-fix — the W82 reviewer probe on the fix tree (red proofs, guards)

Fix-side copy of `research/probes/w82-review-app/`: `probe/src` (the groups `w54` … `w82`, every check
unchanged), `seam-src/`, `fuzz/` and `tla/` are byte-identical to the reviewer's
(`diff -rq research/probes/w82-review-app/probe/src research/probes/w83-fix/probe/src` is empty, the same for
`seam-src`, `fuzz`, `tla`). The reviewer's `w82_poll_seam.rs` calls `FsBatch::process` with the unchanged
signature; it never enters a chunk, so its `chain_search` sees no contested rename and the search alone is what
its `w82a-the-chain-search-…` check measures.

| path | what |
|---|---|
| `run.sh <group>…` | rebuilds the seams from this worktree's `crates/scode-app/src`, builds the probe (`--features w71`), runs the groups; `NOBUILD=1` reuses the binary; logs `logs/probe-<group>.txt` |
| `red-proof.sh <base-rev> <tag> [group…]` | scratch worktree `$HOME/cache/w83-fix-base` at the base (removed on exit); the probe built from the base's `crates/scode-app/src` + this probe's seams in the red target dir (`RED_TARGET`, default `$HOME/cache/w83-fix-red-target`; the cited red run reused the fix target's release deps through `RED_TARGET=$HOME/cache/w83-fix-target`); `UNITS=w83` appends this tree's `w83_tests` (`poll.rs`) to the base's file as `w83_transplant` (`transplant-w83.py`) and runs it there: the app code under test is the base's |
| `chain-red.sh` | the reviewer's `w82` group (+ `w80`, `w79` as controls) at the base `cf12569`, then the transplanted units |
| `chain-head.sh` | every group on the fix tree (`w82` first) |
| `chain-verify.sh` | `chain-head.sh` → `tla/chain-tla.sh` → `guards.sh` → a second `cargo test --workspace` → `guards-ignored.sh` → `fuzz.sh` → `comments-check.py` |
| `proptest-repeat.sh <n>` | the W79b deterministic proptest and the W83 permutation proptest n times each, from this worktree's `crates/scode-app` (the persisted regression file is compared before and after) |
| `chain-final.sh` | the committed tree's guards: workspace ×2, clippy, fmt, `--ignored` (debug app + workspace, release app) |
| `tla/`, `fuzz/`, `comments-check.py`, `willrename_slow.py` | copies of the reviewer's (the TLA texts are byte-identical to `specs/tla/`; the comments listing is `research/probes/w75-fix/logs/comments-w73-diff.txt`) |

Groups: `w82 w80 w79 w78 w77 w76 w75 w74 w72shapes w72mispair w72follow w72reconcile w72editor w72watcher w72spec w73 w71 w66 w64 w62 w60 w58 w54 readdir missed`.
Fixtures live under `$TMPDIR/w55-*` and `$TMPDIR/w26-poll-*` (`TMPDIR=$HOME/cache/tmp`).

Every cargo call goes through `cargo-gated.sh` (no sibling cargo/rustc, `MemAvailable >= 3 GiB`,
`CARGO_BUILD_JOBS=3`, `TMPDIR=$HOME/cache/tmp`, rustc wrapper off, `CARGO_TARGET_DIR=$HOME/cache/w83-fix-target`).
Logs are append-only; the run a claim cites is the last block of its log.
