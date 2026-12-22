# w29-xcut probes — cross-cutting build profile, dependency features, code-profile audit

Status: active · Owner: w29-xcut · Last updated: 2026-12-15 · Depends on: `research/notes/w29-xcut.md`

Every probe is a separate cargo project (empty `[workspace]`, path deps on `/home/thragg/nsh/scode/crates/*`).
Probe names in this directory: `probe-idle` (idle wake-ups + coalescer scratch copy), `probe-startup`
(process start → `App::new` → `open_project` 100k → `IndexReady`), `probe-interner` (scratch copy of the
Tier-3 chunk interner with three hashers), `probe-sjson` (serde_json `float_roundtrip` on/off, no scode crate
in the graph so the workspace feature cannot leak in), `probe-ropey` (ropey `simd` on/off).

Shell for every command (never `/tmp`; own target dir; one cargo build at a time):

```sh
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"; export TMPDIR=$HOME/cache/tmp
export CARGO_TARGET_DIR=$HOME/cache/w29-xcut-target; export CARGO_BUILD_JOBS=4
P=/home/thragg/nsh/scode/research/probes/w29-xcut; S=$HOME/cache/w29-xcut; mkdir -p $S/bin $S/runs $S/probe-runs
```

## Build-profile experiments (note §1, Table 2/3 in `results.md`)

| Number | Command (from `/home/thragg/nsh/scode`) |
|---|---|
| pre-warm (12m27s, 236 crates, load 7–14) | `cargo build --release --workspace --all-targets` |
| baseline `lto=thin`, `codegen-units=1` ×2 | `$P/scripts/exp.sh base` (build + 2 × `cargo run --release -p scode-bench -- --all --audit --json $S/runs/base-N.json`) |
| `lto=fat` ×2 | `CARGO_PROFILE_RELEASE_LTO=fat $P/scripts/exp.sh fat` |
| `-C target-cpu=x86-64-v3` ×2 | `RUSTFLAGS="-C target-cpu=x86-64-v3" $P/scripts/exp.sh v3` |
| PGO (instrument → train on `--all` → merge → `profile-use`) ×2 | `$P/scripts/pgo.sh` (`llvm-profdata` from `rustup component add llvm-tools-preview`) |
| `panic=abort` ×2 | `CARGO_PROFILE_RELEASE_PANIC=abort $P/scripts/exp.sh abort` |
| interleaved A-B-A-B of the saved binaries, N rounds | `cp $CARGO_TARGET_DIR/release/scode-bench $S/bin/scode-bench-<variant>` after each build, then `$P/scripts/interleave.sh 3 base fat v3 pgo abort` |
| tables | `python3 $P/scripts/cmp.py base:1,2 fat:1,2 v3:1,2 pgo:1,2 abort:1,2`; `python3 $P/scripts/mkresults.py > results.md` |

Run-to-run p50 noise on this box is ±10–20 % under sibling load; the interleaved min-of-N p50 is the number to quote.

## Dependency features (note §2)

| Number | Command |
|---|---|
| resolved features per crate | `cargo tree --offline -e features -i <crate> --depth 1` (tokio, serde, serde_json, notify, ropey, smallvec, fff-search, tree-sitter, regex) |
| `float_roundtrip`: cost (E), round-trip mismatches (C1–C4), float-heavy `Value` parse (B) | `cd $P/probe-sjson && cp $P/Cargo.lock . && cargo build --release --offline --bin sjson-nofr && cargo build --release --offline --features fr --bin sjson-fr && $CARGO_TARGET_DIR/release/sjson-nofr && $CARGO_TARGET_DIR/release/sjson-fr` |
| harness path `lsp_diagnostics_5k` with the feature (integer-only payload) | the `float-nofr`/`float-fr` pair of the first probe build was withdrawn: `scode-lsp`'s `serde_json.workspace = true` re-enables the feature through unification, so only the feature-on build exists; the harness number is Table 1 |
| ropey `simd` (= `str_indices/simd`, SSE2 on x86_64) | `cd $P/probe-ropey && cp $P/Cargo.lock . && cargo build --release --offline --bin ropey-nosimd && cargo build --release --offline --features rs --bin ropey-simd && $CARGO_TARGET_DIR/release/ropey-nosimd && $CARGO_TARGET_DIR/release/ropey-simd` |
| Tier-3 interner hashers | `cd $P/probe-interner && cp $P/Cargo.lock . && cargo build --release --offline && $CARGO_TARGET_DIR/release/interner` |

## Idle wake-ups, startup (note §3)

| Number | Command |
|---|---|
| voluntary context switches + CPU over a 10 s window | `cd $P/probe-idle && cp $P/Cargo.lock . && cargo build --release --offline && $CARGO_TARGET_DIR/release/probe-idle <bare\|app\|untrusted\|trusted> <sleep\|poll0\|poll16> 10 [settle-seconds]` (`untrusted`/`trusted` open `$HOME/cache/w6-bench-fixtures/index-100000-tree`; `trusted` spawns the scode-lsp mock server from the probe's own binary) |
| coalescer scratch copy (`crates/scode-index/src/lib.rs:262-273`) | `$CARGO_TARGET_DIR/release/probe-idle coalescer std 10` and `... coalescer blocking 10` |
| startup phases, one JSON line per process (run ≥ 30×) | `cd $P/probe-startup && cp $P/Cargo.lock . && cargo build --release --offline && for i in $(seq 1 30); do $CARGO_TARGET_DIR/release/probe-startup $HOME/cache/w6-bench-fixtures/index-100000-tree $S/scratch-startup; done > $S/probe-runs/startup.jsonl` |

Raw outputs of every run quoted in the note are in `probe-runs/`; the harness JSON records behind
`results.md` are under `$S/runs/` (not copied: 18 records × 15 runs with full sample arrays).
