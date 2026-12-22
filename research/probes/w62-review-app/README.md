# w62-review-app probe

Final confirmation audit of `scode-app` after W61 (`43834fa`, merge first parent `abaced2`).
All writes are under this directory; build scratch is `$HOME/cache/w62-review-app-{target,red-target,base,fuzz-work}`,
logs are `logs/`. Every cargo passes through `cargo-gated.sh` (one cargo at a time, no sibling rustc/cargo,
`MemAvailable >= 3 GiB`, `TMPDIR=$HOME/cache/tmp`; never `/tmp`).

| Piece | What it is |
|---|---|
| `probe/` | Copy of the W60 probe (W55/W54/W53/W48 closure checks + `w58`/`w60` groups verbatim) + `src/w62.rs` final attacks and `w62diag` raw watcher diagnostics. Default run is the W55 64-check probe; `w58`/`w60` are the closure groups; `w62` runs `w62backup` (per-component predicate + held-backup probes) and `w62retarget` (single-file same-batch retarget probes); `w62diag` prints only/batch diagnostics for single-file scenarios. |
| `seam/`, `seam-src/w55_seam.rs`, `make-seam.sh` | Rebuilt from HEAD's `crates/scode-app/src` (verbatim copy + `pub mod w55_seam`). |
| `closure/`, `closure.sh` | Copied W53 and W48 closure probes; seams rebuilt from HEAD by their `make-seam.sh`. Rebuilds seam, builds probe, runs W55 main + `w58` + `w60` + W53 closure (1x + `prepfalse-rename`/`prepnull-rename`) + W48 closure (1x + `prepfalse-rename`). |
| `fuzz/`, `fuzz.sh` | Copy of the W51–W61 operation-model harness repointed at HEAD; canonical trials 0–16 + extended 17–29 (>= 120 s), seed 20261215. |
| `guards.sh` | Workspace `cargo test --workspace --no-fail-fast --offline`, clippy `--all-targets -D warnings`, fmt `--check`, touched crates `--tests -- --ignored`. |
| `red-proof.sh` | Scratch worktree at the merge's first parent (`abaced2` = `43834fa^1`): transplants `tests/w60_fix_app.rs`, poll `w60_tests`, and the W61 watch test, runs them on the parent, removes the worktree. |

## W62 attack results (HEAD)

See `logs/probe-w62-final.txt` and `logs/probe-w62diag-final.txt`. Closure groups all pass at HEAD;
`w62` has PASS controls/matrix plus FAILs for the W62 findings recorded in `research/notes/w62-review-app.md`:
multi-component backup-shaped ancestor after an outer move (clean/dirty), backup-held doc later re-paired when
the backup dir/file is renamed out of the backup-shaped path (clean), unrelated-sibling fallback hijack
(direct watcher + detached RO doc), and a spurious synthetic `Modified` at the new name on old-name recreation (low):
30 PASS / 7 FAIL (checks, `logs/probe-w62-final.txt`); diagnostics in `logs/probe-w62diag-final.txt`.
Nested directory backup renames (exact, unpaired same/cross batch, late pair, inner dir, cross-batch per-file events),
atomic replace (dot/plain temp), rename chains, rename+delete new name, chain+delete, old-name recreate+reload,
rename+delete+recreate, ambiguous-atomic `RescanNeeded` (direct/app), and backup-named-not-derived controls pass.

## W62 closure, guards and fuzz

Closure: main 64 PASS/0 FAIL/8 INFO (`logs/probe-main-run1.txt`), w58 29/0 (`probe-w58.txt`), w60 48/0/6 INFO
(`probe-w60.txt`), W53 closure 63/0/17 INFO + `prepfalse-rename`/`prepnull-rename` exit 0, W48 closure 91/0/1 INFO
+ `prepfalse-rename` exit 0. Red-proof on merge first parent `abaced2` (`logs/red-w61-*.txt`, scratch worktree removed):
`w60_fix_app` 1 pass/1 fail, poll `w60_tests` 3 pass/3 fail, watch W61 atomic-replace test 0 pass/1 fail.

Guards: workspace `cargo test --workspace --no-fail-fast --offline` **915 passed / 0 failed / 6 ignored** exit 0
(`logs/guards-workspace.txt`), clippy `--all-targets -D warnings` exit 0 0 warnings (`guards-clippy.txt`), fmt
`--check` exit 0 (`guards-fmt.txt`), touched crates `--tests -- --ignored` **5 passed / 0 failed** (`guards-ignored.txt`).
Fuzz (release, seed 20261215, `SCRATCH=$HOME/cache/w62-review-app-fuzz-work`): canonical **17 trials / 578 ops / 0
violations / 165.8 s**, extended **13 trials / 442 ops / 0 violations / 127.3 s (>= 120 s)** (`logs/fuzz-*.txt`).
