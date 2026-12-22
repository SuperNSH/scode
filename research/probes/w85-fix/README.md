# w85-fix — the W84 reviewer probe on the fix tree (red proofs, guards)

Fix-side copy of `research/probes/w84-review-app/`: `probe/src` (the groups `w54` … `w84`),
`seam-src/`, `fuzz/` and `tla/` start byte-identical to the reviewer's (`research/probes/w84-review-app`,
the audited tree `0a98c19` = the W83 merge `8e166f0`); the first red run (`logs/red-w84.txt`) was made
with that byte-identical copy before any expectation changed. The fix side then changed
`probe/src/w84.rs`, `probe/src/w82.rs`, `seam-src/w79_seam.rs`, `seam-src/w84_seam.rs` and
`seam-src/w84_poll_seam.rs` — every change is listed with its rationale in `research/notes/w85-fix.md`
(§ Changed expectations).

| path | what |
|---|---|
| `run.sh <group>…` | rebuilds the seams from this worktree's `crates/scode-app/src`, builds the probe (`--features w71,w83`), runs the groups; `NOBUILD=1` reuses the binary; logs `logs/probe-<group>.txt` |
| `red-proof.sh <base-rev> <tag> [group…]` | scratch worktree `$HOME/cache/w85-fix-base` at the base (removed on exit); the probe built from the base's `crates/scode-app/src` + this probe's seams in the red target dir (`RED_TARGET`; the cited probe run reused the fix target's release deps through `RED_TARGET=$HOME/cache/w85-fix-target`); `UNITS=w85` appends this tree's `w85_tests` (`poll.rs`) to the base's file as `w85_transplant` (`transplant-w85.py`) and runs it there: the app code under test is the base's |
| `chain-red.sh` | the reviewer's `w84` group at the base `b34a9b4`, then the transplanted units |
| `chain-head.sh` | every group on the fix tree (`w84` first) |
| `chain-verify.sh` | `chain-head.sh` → `tla/chain-tla.sh` → `guards.sh` → `proptest-repeat.sh 5` → `fuzz.sh` → `guards-ignored.sh` → `comments-check.py` → a second `cargo test --workspace` |
| `proptest-repeat.sh <n>` | the W79b deterministic proptest and the W83 permutation proptest n times each, from this worktree's `crates/scode-app` (the persisted regression file is compared before and after; `TESTS=` overrides the list) |
| `chain-final.sh` | the committed tree's guards: workspace ×2, clippy, fmt, `--ignored` (debug app + workspace, release app) |
| `tla/`, `fuzz/`, `comments-check.py`, `willrename_slow.py` | copies of the reviewer's (the TLA texts are byte-identical to `specs/tla/`; the comments listing is `research/probes/w75-fix/logs/comments-w73-diff.txt`) |

Groups: `w84 w82 w80 w79 w78 w77 w76 w75 w74 w72shapes w72mispair w72follow w72reconcile w72editor w72watcher w72spec w73 w71 w66 w64 w62 w60 w58 w54 readdir missed`.
Fixtures live under `$TMPDIR/w55-*` (`TMPDIR=$HOME/cache/tmp`).

Every cargo call goes through `cargo-gated.sh` (this fix's `flock`, then no sibling cargo/rustc,
`MemAvailable >= 3 GiB`, `CARGO_BUILD_JOBS=3`, `TMPDIR=$HOME/cache/tmp`, rustc wrapper off,
`CARGO_TARGET_DIR=$HOME/cache/w85-fix-target`). The target was hard-link warmed from the finished W84
reviewer's target (same rustc 1.100.1, same `Cargo.lock`: the registry dependencies are reused, every
workspace crate is rebuilt for the worktree path). The transplanted units build in
`$HOME/cache/w85-fix-red-target` (fresh debug).
Logs are append-only; the run a claim cites is the last block of its log. `logs/before-tiebreak/`
keeps the complete `chain-verify.sh` + `chain-final.sh` run made before the two determinism
tie-breaks (`rename_candidates` sorts by `(path, handle)`, `occupant_at` picks the lowest handle);
`logs/*-killed-run*.txt` are the two `chain-verify.sh` starts this agent stopped on corrected
drafts; `logs/probe-w84-killed-run1.txt` (36 → 61 group-cut splits) is the first draft's.
