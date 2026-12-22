# w82-review-app — final confirmation audit of scode-app after W81 (probe, red proofs, guards)

Reviewer-side copy of `research/probes/w81-fix/` (= the W80 reviewer's probe with the fix side's one corrected
`w80b` expectation, which this audit keeps: a carried live offer is re-observed at its destination and the missing loop
emits one `RescanNeeded` for a live offer under observation — W79's rule, pinned by
`w81_a_watcher_folder_rename_that_carries_a_live_offer_or_a_held_prompt_reobserves_it_with_one_rescan`) plus
`probe/src/w82.rs` (group `w82`, feature `w71`), `seam-src/w82_seam.rs` and `seam-src/w82_poll_seam.rs`.
`diff -rq research/probes/w81-fix/probe/src probe/src` reports only `main.rs` (the `w82` module, its two seam
re-exports and its dispatch) and `w82.rs`; `seam-src/w55..w80_seam.rs`, `fuzz/`, `tla/` are byte-identical.

| path | what |
|---|---|
| `probe/src/w82.rs` | `w82a` the carry-admission fixpoint through the seam (real watcher removed, so the injected batch is the only one): a travelling file through open documents onto a blocked end and a chain with a free end (every 3-/4-event delivery order, every chunk split of a 257-event batch), a swap with both documents open (clean and dirty), a chain into a swap, a three- and four-way cycle, two disjoint swaps, a folder swap with same-named files, a closed chain with a second arrival on a link's target, a rename onto the path of a deleted document, the cross-edge batch (a document carried by two blocked renames ahead of an independent swap: the search aborts and the swap is not admitted; two controls), the chain search alone, and real-watcher controls with their delivery recorded; `w82b` the batch-end release through the seam: a loser whose origin a later arrival holds (marked deleted in place), a loser with a free origin, the keeper rules (earliest arrival, reversed arrivals, file owner, the document the batch did not carry), then what the UI does next (`reconcile_moves` on the `RescanNeeded` the release emits; `open_document` at the shared path over 16 projects); `w82c` `rename_file`: an in-IDE folder rename then each editor save shape at the carried path (Vim / Emacs / VS Code / JetBrains, clean and dirty), two in-IDE folder renames before the watcher's echo carrying a KeepMine'd document, a document opened at the target while the move runs (a `FileSystem::rename` hook: the opener blocks on the state lock and lands on the moved document; file and folder), 60 renames racing two open/close threads, the `willRenameFiles` plan rolled back on a headless and a shared editor document (clean and dirty; the fake server returns a `WorkspaceEdit`), a rename between the chunks of a stored batch (INFO) |
| `seam-src/w82_seam.rs` | `FsHook82` (`on_rename` one-shot action inside the state lock, every rename recorded), `live_docs_at`, `docs_at_with_deleted`, `stored_batch`, `take_watcher` |
| `seam-src/w82_poll_seam.rs` | appended to the seam's `poll.rs` by `make-seam.sh` (private access): `carry_onto_and_end` (the W79b unit tests' collision injection, then `plan` → `resolve` → `apply`), `chain_search_app` (`FsBatch::process` + `blocked_cycle` on a fresh project) |
| `willrename_slow.py` | the fake language server of the W80 audit plus `FAKE_WILLRENAME_PLAN=1`: `workspace/willRenameFiles` answers after `FAKE_WILLRENAME_MS` with a `changes` edit on the sibling of the renamed file (`main.rs`: `lib` → `lib2`) |
| `run.sh <group>…` | rebuilds the seams from `ROOT` (the pinned HEAD worktree), syncs the probe there, builds (`--features w71`), runs the groups; `NOBUILD=1` reuses the binary; logs `logs/probe-<group>.txt` |
| `head-worktree.sh add\|remove` | the pinned HEAD scratch worktree `$HOME/cache/w82-review-app-head` (`504ed9e` = the W81 merge's code) |
| `red-proof.sh <base-rev> <tag> [group…]` | scratch worktree at the base (`$HOME/cache/w82-review-app-base`, removed on exit); the probe built from the base's `crates/scode-app/src` + this probe's seams (the `w82` group stripped; `STRIP=w80` drops the `w80` group too for bases older than W79) in the red target dir; every source of a new checkout is touched (one red target dir serves every base); `UNITS=w81\|w79b\|w79\|w77\|w75\|w73` transplants the closing wave's regression tests (read from the pinned HEAD worktree) and runs them there |
| `transplant-w81.py`, `transplant-w79b.py` | `project.rs` `w81_tests` → `w81_transplant` (+ the HEAD mock server); `poll.rs` `w79b_tests` + `w79_tests` → `*_transplant` (+ the pinned regression file); `transplant.py` / `-w79` / `-w75` / `-w73` are the W80 reviewer's |
| `chain-head.sh` | every group on the pinned HEAD (`w82` first) |
| `chain-guards.sh` | `guards.sh` (workspace, clippy `-D warnings`, fmt) → `proptest-repeat.sh 5` (the W79b deterministic property test, pinned file compared before/after) → `fuzz.sh` (canonical 17, extended 13 from trial 17, 14 from 30, 20 from 44; seed 20261215) → `guards-ignored.sh` (debug, the two crates) |
| `chain-red.sh` | W81 at `79ffb6c` (`ad1a3f6^1`: the `w80` group, the `w81` units), W79b at `3f22b95` (`18be9d9^1`, crates = `aa128b4`: the `w80` group's `w80a` half, the `w79b` / `w79` units), W78 at `c9168fb` (`aa128b4^1`: the `w79` + `w78` groups, the `w79` units), W76 at `bdd55d9`, W74 at `301fd58`, W72 at `f1ed6fe` (units) |
| `chain-all.sh` | guards → red, one cargo at a time (`cargo-gated.sh`: no sibling cargo/rustc, ≥ 3 GiB, `CARGO_BUILD_JOBS=3`, `TMPDIR=$HOME/cache/tmp`, `CARGO_TARGET_DIR=$HOME/cache/w82-review-app-target`, rustc wrapper off) |
| `tla/`, `fuzz/`, `comments-check.py` | copies of the fix side's (the TLA texts are byte-identical to `specs/tla/` at HEAD; the comments listing is `research/probes/w75-fix/logs/comments-w73-diff.txt`) |

Groups: `w82 w80 w79 w78 w77 w76 w75 w74 w72shapes w72mispair w72follow w72reconcile w72editor w72watcher w72spec w73 w71 w66 w64 w62 w60 w58 w54 readdir missed`.
Fixtures live under `$TMPDIR/w55-*`.

Logs are append-only. Superseded attempts kept as evidence: the first entry of `logs/red-w79b-build.txt` (the poll seam
compiled into the pre-W79b base: `STRIP=w82` was then added) and `logs/redu-w79b-*` (the transplanted modules were named
`*_tests_transplant`, so the filter matched nothing) — `logs/red-w79b-*` (second entry) and `logs/redu2-w79b-*` are the runs the
note cites. `logs/probe-build.txt` keeps the compile errors of the `w82.rs` drafts before the first green build; `logs/probe-w82.txt`
is the chain-head run and `logs/probe-w82-repeat.txt` the NOBUILD re-run (139 / 4 / 12 each).
