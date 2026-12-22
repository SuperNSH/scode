# w64-review-app probe

Final confirmation audit of `scode-app` after W63 (`ae4a22a`, merge first parent `ae4a22a^1` = `42ff569`).
All writes are under this directory; build scratch is `$HOME/cache/w64-review-app-{target,red-target,base,fuzz-work}`,
logs are `logs/`. Every cargo passes through `cargo-gated.sh` (one cargo at a time, no sibling rustc/cargo,
`MemAvailable >= 3 GiB`, `TMPDIR=$HOME/cache/tmp`; never `/tmp`).

| Piece | What it is |
|---|---|
| `probe/` | Copy of the W62 probe (W55/W54/W53/W48 closure checks + `w58`/`w60`/`w62` groups verbatim) + `src/w64.rs` W64 attacks (`w64` group; sub-filters `w64pred`/`w64hold`/`w64watch`). |
| `seam/`, `seam-src/w55_seam.rs`, `make-seam.sh` | Rebuilt from HEAD's `crates/scode-app/src` (verbatim copy + `pub mod w55_seam`, plus `held_backups` inspector for W64 hold checks). |
| `closure/`, `closure.sh` | Copied W53 and W48 closure probes; seams rebuilt from HEAD by their `make-seam.sh`. Rebuilds seam, builds probe, runs W55 main + `w58` + `w60` + `w62` + `w62diag` + W53 closure (1x + `prepfalse-rename`/`prepnull-rename`) + W48 closure (1x + `prepfalse-rename`). |
| `fuzz/`, `fuzz.sh` | Copy of the W51–W63 operation-model harness repointed at HEAD; canonical trials 0–16 + extended 17–29 (>= 120 s), seed 20261215. |
| `guards.sh` | Workspace `cargo test --workspace --no-fail-fast --offline`, clippy `--all-targets -D warnings`, fmt `--check`, touched crates `--tests -- --ignored`. |
| `red-proof.sh` | Scratch worktree at `ae4a22a^1` (`42ff569`): transplants the W63 regression tests (poll `w62_tests` primary tests, watch `w62_0*` tests, `tests/w62_fix_app.rs`), runs them on the parent, removes the worktree. |

## W64 attack groups

- `w64` predicate: outer+inner directory moves in either order (same/cross batch, with per-file events), clean/dirty; combined inserted-parent backup directory.
- `w64` hold: unpaired and late-pair backup path moves after a hold, hold clear conditions (source reappearance Created/Modified, reload failure/success, reopen, KeepMine+save, resolve Reload, refused save, never by time), and a held doc's later genuine rename (exact, unpaired, directory).
- `w64` watch: old-name recreate + atomic replace write reporting, created-only sibling no guess, ambiguous overwrite candidates, rename+delete then unrelated sibling overwrite.
