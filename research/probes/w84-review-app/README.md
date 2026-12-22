# w84-review-app — final confirmation audit of scode-app after W83 (probe, red proofs, guards)

Reviewer-side copy of `research/probes/w83-fix/` (= the W82 reviewer's probe with the fix side's one
corrected `w80b` expectation, kept as W82–W83 kept it) plus `probe/src/w84.rs` (group `w84`, feature
`w71`), `seam-src/w84_seam.rs`, `seam-src/w84_poll_seam.rs` and the seam crate's `w83` feature: the
W83-only helpers of the poll seam (`contested_of`, `batch_flags`, `chunked_batch`) sit behind it, so
the same files compile on the pre-W83 base and the `w84` group runs there (built without `w83`).
`diff -rq research/probes/w83-fix/probe/src probe/src` reports only `main.rs` (the `w84` module, its two
seam re-exports and its dispatch) and `w84.rs`; `seam-src/w55..w82_*.rs`, `fuzz/`, `tla/` are
byte-identical.

| path | what |
|---|---|
| `probe/src/w84.rs` | `w84a` compositions through the seam (real watcher removed, so the injected batch is the only one; every order: all permutations up to 4 events, disk / reversed / rotations / 4 shuffles beyond), each under four checks — lands the same in every order; lands each document on its own file in the chronological (disk) order; keeps the invariants in every order; a chronological batch split over two poll chunks lands like one chunk (every split, through the real `poll_events` path with filler events): contested + chain + swap + rotation in one batch, two contested sources on one target, two files onto one free path (clean, dirty), one source two destinations, folder renamed then a file moved out of / into its new name, a file moved into a folder then the folder renamed, a folder moved into another folder then the outer renamed, an inner folder moved out then the outer renamed (and the reverse), a folder swap with an inner file swap, a folder swap then a file moved out, a contested chain with a dirty swap; a document deleted on disk at the source of a contested pair; the deleted-in-place loser under contested renames (two destinations from the shared path, two renames onto it, one rename onto it, the keeper renamed away) |
| `w84b` | the permutation property with folders, dirty and deleted documents and chunked batches: a seeded search (xorshift\*, 240 cases by default, `W84_CASES` overrides) over 7 files in two folders — ops `Move` (onto a free slot or another content's path), `Twice`, `Swap`, `Rot3`, `Folder` (`sub`/`other → sub2`, folder swap) — a random open / dirty / delete mask; each case in the disk order, reversed, two seeded shuffles (one chunk) and every two-chunk split of the disk order (real poll path): landings compared, invariants and the dirty documents' edits checked in every run |
| `w84c` | the loser under its keeper, everything the UI does next: save / KeepMine / save, reconcile, reopen (headless + shared), reload, follow (onto the shared path, offered and dismissed; to its own file elsewhere), the keeper closed (reopen, shared open, reconcile), `rename_file` of the shared path (and the next watcher batch), `delete_file` (Discard; SaveAll over a dirty loser), session restore of the shared path |
| `w84d` | end to end with the real watcher: a file swap then the Vim / Emacs / VS Code / JetBrains save shape at the carried path (clean and dirty); an inner folder moved out then its outer folder renamed (delivery recorded on a watcher of its own, 5 runs); a file moved into a folder then the folder renamed |
| `seam-src/w84_seam.rs` | `live_shared_paths` (paths named by more than one document not deleted on disk), `docs_table`, `live_docs`, `resolves_to` (`document_at`, feature `w83`) |
| `seam-src/w84_poll_seam.rs` | appended to the seam's `poll.rs` by `make-seam.sh` (private access, feature `w83`): `contested_of` (the chunk's contested set), `batch_flags`, `chunked_batch` (the poll loop's chunk handling under one lock hold) |
| `run.sh <group>…` | rebuilds the seams from `ROOT` (the pinned HEAD worktree), syncs the probe there, builds (`--features w71,w83`), runs the groups; `NOBUILD=1` reuses the binary; logs `logs/probe-<group>.txt` |
| `head-worktree.sh add\|remove` | the pinned HEAD scratch worktree `$HOME/cache/w84-review-app-head` (`0a98c19` = HEAD; crates = the W83 merge `8e166f0`) |
| `red-proof.sh <base-rev> <tag> [group…]` | scratch worktree at the base (`$HOME/cache/w84-review-app-base`, removed on exit); the probe built from the base's `crates/scode-app/src` + this probe's seams without the `w83` feature in the audit target (`RED_TARGET`); `STRIP=w82` drops the `w84` + `w82` groups and seams, `STRIP=w80` the `w80` group too (bases older than W79); `UNITS=w83\|w81\|w79b\|w79\|w77\|w75\|w73` transplants the closing wave's regression tests (read from the pinned HEAD worktree) and runs them there |
| `transplant-w83.py`, `transplant-w81.py`, `transplant-w79b.py`, `transplant-w79.py`, `transplant.py`, `transplant-w75.py`, `transplant-w73.py` | the W83 fixer's and the W82 reviewer's (module → `*_transplant`) |
| `chain-head.sh` | every group on the pinned HEAD (`w84` first) |
| `chain-guards.sh` | `guards.sh` (workspace, clippy `-D warnings`, fmt) → `proptest-repeat.sh 5` (both deterministic proptests, pinned file compared before/after) → `fuzz.sh` (canonical 17, extended 13 from trial 17, 14 from 30, 20 from 44; seed 20261215) → `guards-ignored.sh` (debug, the two crates; `scode-app` release) → `tla/chain-tla.sh` |
| `chain-red.sh` | W83 at `cf12569` (`8e166f0^1`: the `w82` + `w84` groups + `w80` / `w79` controls, the `w83` units), W81 at `79ffb6c`, W79b at `3f22b95`, W78 at `c9168fb`, W76 at `bdd55d9`, W74 at `301fd58`, W72 at `f1ed6fe` |
| `chain-final.sh` | `chain-head.sh` → the comments listing → `chain-red.sh` |
| `chain-final3.sh` | after it (it waits for `chain-final-done.txt`, so no two probe runs or builds of this audit overlap): rebuilds the probe from the final sources and runs `w84` (the run the note cites), then `w82` and `w80` (their fake server was still missing: see below) |
| `chain-final4.sh` | after `chain-red3.sh`: `w82` and `w80` again (the runs the note cite) |
| `chain-red2.sh` | after that: W83's probes at `cf12569` again (the `w84` group compiles there without `w83`), W79b's probes at `3f22b95` with `STRIP=w82` (no `FsBatch::blocked_cycle` there: the `w84` + `w82` groups are dropped), `w71` at HEAD again |
| `chain-red3.sh` | after that: W81's probes at `79ffb6c` |
| `chain-all.sh` | `chain-guards.sh` → `chain-head.sh` → `chain-red.sh` |
| `tla/`, `fuzz/`, `comments-check.py`, `willrename_slow.py` | copies of the fix side's (the five repo specs are byte-identical to `specs/tla/`; the `SaveWatchMoves` amendment lives only in the probe copy, as W77–W83 left it; the comments listing is `research/probes/w75-fix/logs/comments-w73-diff.txt`) |

Groups: `w84 w82 w80 w79 w78 w77 w76 w75 w74 w72shapes w72mispair w72follow w72reconcile w72editor w72watcher w72spec w73 w71 w66 w64 w62 w60 w58 w54 readdir missed`.
Fixtures live under `$TMPDIR/w55-*` (`TMPDIR=$HOME/cache/tmp`).

Every cargo call goes through `cargo-gated.sh`: it takes this audit's `flock`
(`$HOME/cache/w84-review-app.cargo.lock`, so this agent's calls never overlap whatever script issues
them), then waits for no sibling cargo/rustc and `MemAvailable >= 3 GiB`; `CARGO_BUILD_JOBS=3`; rustc
wrapper off; `CARGO_TARGET_DIR=$HOME/cache/w84-review-app-target`. The target was warmed with hard
links from the finished W83 fixer's target (same rustc 1.100.1, same `Cargo.lock`: only the registry
dependencies are reused, every workspace crate is rebuilt for the worktree path).

Logs are append-only. Kept as evidence. `logs/guards-workspace-killed-run1.txt` is the first guard
run, killed by this agent after its compile to add the cargo lock to `cargo-gated.sh` (the chain was
restarted; `logs/chain-guards.txt` is the run the note cites). `run.sh` pointed the `w80c` / `w82c`
fake language server at a file `sync-probe.sh` did not copy into the pinned worktree, so the server
never started and those groups died in their 10 s `initialize` window in `chain-head.sh` and in the
first repeat (`server never initialized`; `logs/probe-w{82,80}-chain-head-load-flake.txt`,
`logs/probe-w{82,80}-chain-final3-missing-fake-server.txt`); `sync-probe.sh` copies the file now
and `logs/probe-w{82,80}.txt` are `chain-final4.sh`'s runs (143 / 0 / 12, 38 / 0 / 0). One `w71`
check saw an empty candidate list once (`logs/probe-w71-chain-head.txt`: the bounded scan's index
snapshot had not yet seen a directory the fixture creates after the project opens); the repeat is
`logs/probe-w71.txt` (26 / 0 / 0). A rebuild this agent started while `chain-head.sh` was still
running its groups could not replace the running binary (`Text file busy`, nothing ran); from
`chain-final3.sh` on every chain waits for the previous one's done file. The first `chain-red.sh`
pass could not build the probe at `cf12569` and `79ffb6c` (the `w84` group's no-`w83` branch did
not compile there: `logs/red-w82-build.txt`, `logs/red-w81-build.txt`) nor at `3f22b95` without
`STRIP=w82` (`logs/red-w79b-build.txt`: no `FsBatch::blocked_cycle` there); `chain-red2.sh` /
`chain-red3.sh` are the runs the note cites (`red2-*`, `red3-*`), the units of every wave ran in
the first pass (`redu-*`). `logs/probe-w84-chain-head.txt` is the `w84` group before the two
certain-landing extensions; `logs/probe-w84.txt` is the final run. The two local `W84_CASES=24`
iteration runs before the check set was split into the four per-scenario checks are not kept.
