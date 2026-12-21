# w87-poll — package A of W87 (rows A-1, A-2, A-3): fix-side probe and logs

Fix-side copy of `research/probes/w86-review-app/` (the W86 reviewer's probe: every group `w54` … `w86w`,
`seam-src/`, the seam build scripts, byte-identical `probe/src/w86.rs` and `probe/src/w86w.rs`) plus this
package's own files: `probe/src/w87.rs` (group `w87`), `cargo-gated.sh`, `run.sh`, `logs/`. The fuzz, TLC,
guard and transplant scripts of the reviewer are not copied (the W87 brief asks for minimal verification).

| path | what |
|---|---|
| `probe/src/w87.rs` | group `w87`, deterministic through the seam: `w87a` the three deliveries the real watcher produced for a folder swap followed by a file moved out of it (the stale pre-swap source `Renamed(h.txt ← sub/g.txt)`, the temp folder beside its removal `Removed(T), Renamed(h.txt ← T/g.txt)`, the bare `Created(h.txt)`) — the first two land every document on its own file with nothing offered, the third is a candidate never a carry (`DeletedOnDisk`, exactly `h.txt` offered, the other folder's document untouched) and `follow_move` completes it; `w87b` the halves of a swap in two emissions through the poll path (a file swap clean and dirty, a folder swap, an inner file swap before the folder swap, an inner swap plus the first folder half with the temp-folder file rename in the second emission); `w87c` an unpaired half never applies alone and is dropped at the next emission; `w87d` the W86-01 capture shape (the reviewer's open set: `a.txt`, `b.txt`, `sub/inner/h.txt`) |
| `cargo-gated.sh` | this package's cargo lock (`flock`), waits for `MemAvailable >= 2.5 GiB` (sibling cargo/rustc processes are allowed in this wave), `CARGO_BUILD_JOBS=2`, `CARGO_TARGET_DIR=$HOME/cache/w87-poll-target`, `TMPDIR=$HOME/cache/tmp`, rustc wrapper off; appends to `logs/<name>.txt` |
| `run.sh <group>…` | rebuilds the seams from this worktree's `crates/scode-app/src`, builds the probe (`--release --features w71,w83`), runs the groups into `logs/probe-<group>[-<TAG>].txt`; `NOBUILD=1` reuses `$CARGO_TARGET_DIR/release/w87-poll-probe`; `TAG=<base\|fix…>` names the logs |
| `logs/unit-w87-base.txt` | `cargo test -p scode-app --lib w87_tests` on the base `poll.rs` (the test module alone added): **2 passed / 10 failed** |
| `logs/unit-w87-final3.txt`, `logs/unit-poll-final3.txt` | the final tree: `w87_tests` **12 passed**; the whole `poll::` module **131 passed / 0 failed** (both deterministic proptests included) |
| `logs/unit-poll-fix1.txt`, `-fix2.txt`, `-fix3.txt`, `-final.txt`, `logs/unit-w87-fix1.txt`, `-fix3.txt`, `-final.txt` | the iterations: the first fix draft failed the W83 permutation proptest (a rotation of files completed by identity) and the W79 proptest (a held half left a document unobserved); the second still failed W79 (a half whose rotation was complete in its batch); `unit-w87-fix1`/`-fix3` show the two A-3 gaps the units caught (the blocked carry's occupant observed against the file that took its place; a test helper that flagged dirty documents); `-final.txt` is the lazy-identity refactor with an inverted predicate (7 of 12) |
| `logs/probe-w86-base.txt`, `probe-w86w-base.txt`, `probe-w87-base.txt` | the groups on the base `poll.rs` (the fix stashed): `w86` **89 / 7 / 31**, `w86w` **5 / 6 / 7**, `w87` **2 / 8 / 0** |
| `logs/probe-w86-fix{,2,3}.txt`, `probe-w86-final.txt`, `probe-w86-final2.txt` | the fix tree: `w86` **93 / 3 / 31** five times |
| `logs/probe-w86w-fix{,2,3,4}.txt`, `probe-w86w-final.txt`, `probe-w86w-final2.txt` | the fix tree, six 5-run series of the `w86w` group: 9/2/8, 8/3/7 ×3, 7/4/7, 9/2/7 |
| `logs/w86w-trace8-run{1,2,3}.txt`, `logs/w86w-trace10-run{1,2,3}.txt` | six further series of the `w86w` group with `W86W_SHAPE_RUNS=8` / `=10` and `W86W_RUNS=1` (the `W86_TRACE` lines, and for `trace10` the `W86W_EVENTS` per-run event lines, stripped) |
| `logs/probe-w87-fix.txt`, `probe-w87-final2.txt` | the fix tree: `w87` **10 / 0 / 0** |
| `logs/check-final2.txt`, `clippy-final2.txt`, `fmt-check-final.txt` | `cargo check -p scode-app` exit 0; `cargo clippy -p scode-app --all-targets --offline -- -D warnings` exit 0; `cargo fmt -p scode-app -- --check` exit 0 |
| `logs/probe-build.txt`, `probe-build-dbg.txt`, `seam-main.txt` | the probe builds (append-only: the base builds, two compile errors of the first `w87.rs` draft, the fix builds; the `dbg` build is the one that printed per-run events for the `trace10` logs, its `w86w.rs` restored before the final runs) |

Groups run here: `w86`, `w86w`, `w87`. Fixtures live under `$TMPDIR/w55-*`.
