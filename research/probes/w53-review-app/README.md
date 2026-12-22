# w53-review-app probe

Closing re-audit of `scode-app` after W51 (`8b78a59`) and W52 (`6b2d007`): `research/notes/w53-review-app.md`.

Three pieces, all read-only on `crates/**`, `docs/**`, `specs/**`:

| Piece | What it is |
|---|---|
| `logs/probe48-head-run{1,2}.txt`, `logs/probe48-prepfalse.txt` | The W48 probe (`research/probes/w48-review-app/probe`, unmodified) rebuilt and re-run twice against HEAD, plus its `prepfalse-rename` mode (closure, step 1) |
| `probe/` + `seam/` + `seam-src/` + `make-seam.sh` | The W53 probe: W51/W52 attacks and the part-4 checks. `seam/` is a verbatim copy of `crates/scode-app/src` plus two appended lines in `lib.rs` (`#[doc(hidden)] pub mod w53_seam;`) and `seam-src/w53_seam.rs`, which exposes the deterministic `process_fs_event` seam (`inject`/`timed_inject`), the pending-queue helpers and a few `pub(crate)` readers. `make-seam.sh` rebuilds it and prints the diff against `crates/` (expected: only the `lib.rs` tail and the new file) |
| `red-proof.sh` | Red-proof of the W51 and W52 regression tests on each merge's first parent, in a scratch worktree under `$HOME/cache` (removed before finishing); `logs/red-*.txt` are its outputs |

Build and run (from the repo root; the gate scripts refuse to start a cargo while another
cargo runs or under 3 GiB `MemAvailable`; nothing uses `/tmp`):

    research/probes/w53-review-app/make-seam.sh
    research/probes/w53-review-app/cargo-gated.sh probe-build cargo build --release --offline --manifest-path research/probes/w53-review-app/probe/Cargo.toml
    $HOME/cache/w53-review-app-target/release/w53-review-app-probe
    research/probes/w53-review-app/red-proof.sh all
    research/probes/w53-review-app/guards.sh

Probe lines: `PASS` = control or confirmed closure, `FAIL` = finding (the reproducer output
is on the line), `INFO` = observation. Exit code 1 when any check FAILs. `logs/probe-head-run5.txt`
is the quoted run (`53 PASS / 8 FAIL / 10 INFO`); run 4 is the same tree before two probe-side
expectation bugs were fixed (see the note's method paragraph).

W54 (`research/notes/w54-fix-app.md`) probe-side expectation changes, each red on the pre-fix tree (`logs/probe-w54-red-8ce4a92.txt`)
and green on the fixed tree (`logs/probe-w54-green.txt`): the 100k late-pair check asserts the brief's budget (`inject <= 10 ms` per missing doc,
`<= 200 ms` for 20; pre-fix 266 ms / 4.7 s); the fresh-shared-open check (`missed.rs`) asserts the fixed contract — the conflict is
visible at open, a save before KeepMine is `E_CONFLICT` with the disk untouched, KeepMine + Save reports `(true, true)` — because the
reviewer's `Ok((true, false))` would violate SaveWatch `NoUnconsentedOverwrite`; and `prepnull-rename` (a mode of the W48 fake server,
`FAKE_PREPARE=null`) asserts `prepare_rename`/`rename` stop with `E_LSP` and no rename frame (W53-08).
