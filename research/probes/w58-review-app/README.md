# w58-review-app probe

Closing re-audit of `scode-app` after W57 (`252d984`); note `research/notes/w58-review-app.md`.
All writes are under this directory; build scratch is `$HOME/cache/w58-review-app-{target,base,red-target,fuzz-work}`,
logs are `logs/`. Every cargo passes through `cargo-gated.sh` (one cargo at a time, no sibling rustc/cargo,
`MemAvailable >= 3 GiB`, `TMPDIR=$HOME/cache/tmp`; never `/tmp`).

| Piece | What it is |
|---|---|
| `probe/` | Copy of `research/probes/w55-review-app/probe` (W54/W53/W48 closure checks verbatim) + `src/w58.rs` new attacks. Default run (no arg) is exactly the W55 64-check probe; `w58` runs only the new attacks (groups: `backup`, `watcher`, `ignore`, `saveall`, `drain`). |
| `seam/`, `seam-src/w55_seam.rs`, `make-seam.sh` | Seam rebuilt from HEAD's `crates/scode-app/src` by `make-seam.sh` (copy verbatim + `pub mod w55_seam`). |
| `closure/` | Copy of W55's `closure/w53-review-app` (W53 expectations) and `closure/w48-review-app`; seams rebuilt from HEAD by their `make-seam.sh`. |
| `closure.sh` | Rebuilds seams, builds the probe, runs the W55 probe (1x), the W53 closure probe (1x + prepfalse/prepnull) and the W48 closure probe (1x + prepfalse). |
| `fuzz/` | Copy of the W51–W55 operation-model harness repointed at HEAD; `fuzz.sh` builds release and runs canonical trials 0–16 + extended 17–29 (>= 120 s). |
| `guards.sh` | Workspace `cargo test --workspace --no-fail-fast`, clippy `-D warnings`, fmt `--check`, and the four touched crates `-- --ignored`. |
| `red-proof.sh` | Scratch worktree at `252d984^1` = `e8a5109`: transplants `tests/w57_fix_app.rs`, poll.rs `w57_tests`, and the compiling watch.rs regression tests; runs them on the parent, removes the worktree. |

## W58 attack results (HEAD crates = 252d984)

`logs/w58-attack-run2.txt` (also run1): **7 FAIL** lines = 4 findings (W58-01 unpaired-batch backup repath/write, W58-02 genuine rename to backup shape, W58-03 same-batch rename+write retarget drop, W58-04 save_as shared pending refusal).
Controls that passed: API rename to backup-shaped names (clean + dirty), shared clean/dirty backup-rename save,
split-batch clean backup save, single-file `set_only` retarget (old quiet, new fires, no duplicate rename),
detached RO watcher `only`/`detached_file` update, `IgnoreSet::empty()` under `.git`/`node_modules`/`target`
with siblings silent, SaveAll multi-doc close referee + retry bounds + delete_project, delete_file folder,
shared save once-per-call with keystrokes at guard/mark-saved-current and SaveAll retry-once.

Baselines: W55 main probe 64 PASS/0 FAIL/8 INFO; W53 closure 63/0/17; W48 closure 91/0/1; workspace guard 895 passed/0 failed/6 ignored; clippy/fmt exit 0; ignored 5 passed/0 failed; fuzz canonical 17 trials/578 ops/0 violations (166.9 s), extended 13 trials/442 ops/0 violations (127.2 s).

## W59 expectation correction

W58-02 owner decision (see `research/notes/w59-fix-app.md`): a backup-shaped destination is never followed even when the source is absent; the doc stays `DeletedOnDisk` at the old path and the user reopens/finds the moved file. The four genuine-rename probes were therefore renamed `decision-w58-*` and now expect the old path + `DeletedOnDisk`, the backup file untouched, and the detached RO `only` filter still on the old path. The W58-01 unpaired/watcher probes and all other W58 controls are unchanged (`logs/w59-*`).

## W59 fix results

Final `w58` group: 29 PASS / 0 FAIL (`logs/w59-probe-final-w58.txt`, 43 s); main probe 64 PASS / 0 FAIL / 8 INFO (`logs/w59-probe-final-main.txt`, 72 s); workspace 906 passed / 0 failed / 6 ignored; touched crates 520 passed / 0 failed / 5 ignored + ignored 5 passed / 0 failed; clippy/fmt exit 0; TLC 5/5 (DocSync 363/114, ExtRpc 848/227, LspSync 13701/2461, SaveWatch 6564/1202, SearchCancel 126/28); fuzz canonical 17 trials/578 ops/0 violations (165.8 s), extended 13 trials/442 ops/0 violations (127.6 s, >= 120 s), counts identical to W58. Pre-fix red: `logs/w59-red-w58-prefix.txt` (7 FAIL lines), `logs/w59-red-poll-w59-prefix.txt`, `logs/w59-integration-prefix-w58-04.txt`.
