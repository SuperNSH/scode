# w55-review-app probe

Closing re-audit of `scode-app` after W54 (`7909e1c`): `research/notes/w55-review-app.md`. Read-only on `crates/**`,
`docs/**`, `specs/**`; everything below writes only under this directory, `$HOME/cache/w55-review-app-target` (build),
`$HOME/cache/w55-review-app-red-target` (red-proof build), `$HOME/cache/w55-review-app-base` (scratch worktree),
`$HOME/cache/w55-review-app-fuzz-work` (fuzz fixtures) and `$HOME/cache/w55-logs` (raw logs; the quoted ones are
copied into `logs/`). Every cargo goes through `cargo-gated.sh` (one cargo at a time, no sibling rustc, ≥ 3 GiB
`MemAvailable`, never `/tmp`).

| Piece | What it is |
|---|---|
| `closure/w53-review-app/`, `closure/w48-review-app/` | Copies of the W53 and W48 probes (path depths adjusted; the W53 copy carries the W54 expectations) rebuilt against HEAD and run twice each (`closure.sh`); `closure/w53-review-app/make-seam.sh` rebuilds its seam from `crates/scode-app/src` |
| `seam-src/w55_seam.rs`, `seam/`, `make-seam.sh` | The seam: `seam/` is `crates/scode-app/src` verbatim plus `pub mod w55_seam` (deterministic `process_fs_event` injection `inject`/`timed_inject`, pending-queue writers, `DocFileState` reader, watcher/root readers). `make-seam.sh [repo-root]` rebuilds it and prints the diff (expected: the `lib.rs` tail and the new file only) |
| `probe/` | The W55 attack probe (`w54.rs` = the brief's eight W54 items, `readdir.rs` = `read_dir_bounded` direct checks incl. the 100k budget, `missed.rs` = what the lineage missed). Lines: `PASS` control or confirmed closure, `FAIL` finding (reproducer output on the line), `INFO` observation. Exit 1 on any FAIL. Usage: `w55-review-app-probe [w54\|readdir\|missed]` |
| `red-proof.sh [sha]` | Red-proof of the W54 regression tests on `7909e1c^1` (`8ce4a92` by default) in the scratch worktree: the 12 integration tests verbatim, the three `w53_06_*` unit tests and the `decode_prepare_rename_null` test transplanted, and the W53 probe (W54 expectations) built against the parent's source; the worktree is removed at the end |
| `fuzz/` | The operation-model fuzz harness (the W51/W52/W54 harness repointed at HEAD; `fuzz.sh` runs canonical trials 0–16 and extended trials 17–29) |
| `guards.sh` | `cargo test --workspace --no-fail-fast`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all -- --check`, and the four touched crates `-- --ignored` |
| `cargo-gated.sh` | The gate every build/test/run goes through |

Order used in the audit: `make-seam.sh`; build `probe/`; run it; `closure.sh`; `fuzz.sh`; `guards.sh`; `red-proof.sh`.
`logs/seam-diff.txt` is the seam diff at HEAD (`584b4b4`; crates identical to `7909e1c`).

W57 fix-side expectation change (`missed.rs`, dirty backup-rename case): the assertion now requires `ChangedOnDisk`, a refused save (`E_CONFLICT`), then `KeepMine` + save writing the source (`USER EDITS\n`) with the backup unchanged — SaveWatch `NoUnconsentedOverwrite` and the W53-05 contract forbid saving while a conflict is visible without consent. Pre-fix red run on `81bc1f8` (`logs/probe-w57-prefix-red.txt`) and final green run are stored under `logs/`.
