# w60-review-app probe

Closing re-audit of `scode-app` after W59 (`c83e411`); note `research/notes/w60-review-app.md`.
All writes are under this directory; build scratch is `$HOME/cache/w60-review-app-{target,red-target,base,fuzz-work}`,
logs are `logs/`. Every cargo passes through `cargo-gated.sh` (one cargo at a time, no sibling rustc/cargo,
`MemAvailable >= 3 GiB`, `TMPDIR=$HOME/cache/tmp`; never `/tmp`).

| Piece | What it is |
|---|---|
| `probe/` | Copy of the W58 probe (W55/W54/W53/W48 closure checks + `w58` group verbatim) + `src/w60.rs` closing attacks. Default run is the W55 64-check probe; `w58` runs the W58 group; `w60` runs the W60 attacks (`w60backup`, `w60genuine`, `w60attack`, `w60retarget`, `w60saveas`); `w60diag` runs the atomic-replace watcher diagnostics. |
| `seam/`, `seam-src/w55_seam.rs`, `make-seam.sh` | Rebuilt from HEAD's `crates/scode-app/src` (verbatim copy + `pub mod w55_seam`). |
| `closure/` | Copied W53 and W48 closure probes; seams rebuilt from HEAD by their `make-seam.sh`. |
| `closure.sh` | Rebuilds seams, builds the probe, runs the W55 main probe, W53 closure (1x + `prepfalse-rename`/`prepnull-rename`), W48 closure (1x + `prepfalse-rename`). |
| `fuzz/`, `fuzz.sh` | Copy of the W51–W59 operation-model harness repointed at HEAD; canonical trials 0–16 + extended 17–29 (>= 120 s). |
| `guards.sh` | Workspace `cargo test --workspace --no-fail-fast --offline`, clippy `--all-targets -D warnings`, fmt `--check`, touched crates `-- --ignored`. |
| `red-proof.sh` | Scratch worktree at `c83e411^1` = `388b535`: transplants `tests/w59_fix_app.rs`, poll `w59_tests`, and the two W59 watch tests, runs them on the parent, removes the worktree. |

## W60 attack results (HEAD)

See `logs/w60-run3.txt` (41 PASS / 7 FAIL, 20 s) and `logs/w60-diag.txt`. The seven FAIL lines are two findings:
directory backup-shaped rename with per-file events follows the backup directory (4 exact + 2 unpaired cases), and a
detached RO same-batch rename + atomic replace is silently dropped (`Batch([])`). All 11 predicate shapes × clean/dirty
across exact Renamed, unpaired same-batch, cross-batch, directory pairing, `find_late_pair`, and the genuine-rename
trade-off pass; shared `save_as` guard/mark drain, one-write/continued-typing checks pass.

Baselines: W58 main probe 64 PASS/0 FAIL/8 INFO (`probe-main-run1.txt`); W58 `w58` group 29 PASS/0 FAIL
(`probe-w58-baseline.txt`, rerun log after final build); W53 closure 63/0/17; W48 closure 91/0/1; prepfalse/prepnull exit 0.
Red-proof on `c83e411^1`: `w59_fix_app` 2 passed / 2 failed, poll `w59_tests` 2 passed / 3 failed, watch 0 passed / 2
failed (the W58-02 decision pins and exact-arm control pass on the parent by design).


## Guards and fuzz (HEAD crates)

Workspace `cargo test --workspace --no-fail-fast --offline`: **906 passed / 0 failed / 6 ignored** (59 binaries, exit 0, `logs/guards-workspace.txt`); clippy `--all-targets -D warnings` exit 0 (`logs/guards-clippy.txt`); fmt `--check` exit 0 (`logs/guards-fmt.txt`); touched crates `--tests -- --ignored` **5 passed / 0 failed** (`logs/guards-ignored.txt`). Operation-model fuzz (release, seed 20261215, `SCRATCH=$HOME/cache/w60-review-app-fuzz-work`): canonical **17 trials / 578 ops / 0 violations / 166.1 s** (`logs/fuzz-canonical.txt`), extended **13 trials / 442 ops / 0 violations / 129.2 s (>= 120 s)** (`logs/fuzz-extended.txt`), per-op counts identical to W58/W59.
