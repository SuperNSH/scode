# w66-review-app probe

Final confirmation audit of `scode-app` after W65 (`becec10`, merge first parent `becec10^1` = `31eaf78`).
All writes are under this directory; build scratch is `$HOME/cache/w66-review-app-{target,red-target,base,fuzz-work}`,
logs are `logs/`. Every cargo passes through `cargo-gated.sh` (one cargo at a time, no sibling rustc/cargo,
`MemAvailable >= 3 GiB`, `TMPDIR=$HOME/cache/tmp`; never `/tmp`).

| Piece | What it is |
|---|---|
| `probe/` | W64 probe (W55/W54/W53/W48 closure checks + `w58`/`w60`/`w62`/`w64` groups verbatim) + `src/w66.rs` W66 attacks (`w66` group; sub-filters `pair`/`hold`/`pred`/`watch`). |
| `seam/`, `seam-src/w55_seam.rs`, `make-seam.sh` | Rebuilt from HEAD's `crates/scode-app/src` (verbatim copy + `pub mod w55_seam`, including `held_backup_state` inspector). |
| `probe/src/watch_seam.rs`, `make-watch-seam.sh` | Verbatim copy of HEAD's `crates/scode-workspace/src/watch.rs` with test module stripped and a `convert_probe` accessor appended, for deterministic raw debounced-event batches. |
| `closure/`, `closure.sh` | Copied W53 and W48 closure probes; seams rebuilt from HEAD by their `make-seam.sh`. Rebuilds seams, builds probe, runs W55 main + `w58` + `w60` + `w62` + `w62diag` + `w64` + `w66` + W53 closure (1x + `prepfalse-rename`/`prepnull-rename`) + W48 closure (1x + `prepfalse-rename`). |
| `fuzz/`, `fuzz.sh` | Copy of the W51–W65 operation-model harness repointed at HEAD; canonical trials 0–16 + extended 17–29 (>= 120 s), seed 20261215. |
| `guards.sh` | Workspace `cargo test --workspace --no-fail-fast --offline`, clippy `--all-targets -D warnings`, fmt `--check`, touched crates `--tests -- --ignored`. |
| `red-proof.sh` | Scratch worktree at `becec10^1` (`31eaf78`): transplants the W65 regression tests (poll `w64_tests`, watch `w64_0*`, `tests/w64_fix_app.rs`), runs them on the parent, removes the worktree. |
| `collision.c` | Constructs a 10-byte printable-ASCII FNV-1a 64 collision pair for W66-01; output in `collision.txt`. |

## W66 attack groups

- `w66` pair: identical-content copy decoys (single + with real move), truncated/padded variants, encoding change
  across unpaired rename + observed-then-follow, edit-save moving identity vs old-content decoy, FNV64 10-byte
  collision, exact Renamed with changed content, hardlink decoy ambiguity.
- `w66` hold: copied held-backup bytes refused (file clean/dirty, dir, late-pair), genuine new same-bytes file
  refused (documented trade-off behavior), lone source Removed unlocking backup move (file clean/dirty + dir),
  source-removal + copied bytes control, source reappearance clear control.
- `w66` pred: depth-increase nested backup dir, depth-increase own backup component, dir named backup of source
  basename, own-backup-component controls, shallower move, cross-directory backup basename decision control,
  inserted-parent control.
- `w66` watch: old-name recreate same content (synthetic + real RO), missing-only sibling destroy+create with and
  without Modified, ambiguity controls, modify-then-rename write report, content-stamp FNV collision, real
  write-then-rename RO, rename chain atomic recreate.
