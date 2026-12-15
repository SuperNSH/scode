# w29-perf-doc-proto probes

Rerun every number in `research/notes/w29-perf-doc-proto.md`:

```sh
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"
export TMPDIR=$HOME/cache/tmp
export CARGO_TARGET_DIR=$HOME/cache/perf-shared
export CARGO_BUILD_JOBS=4
cargo run --release --manifest-path research/probes/w29-perf-doc-proto/Cargo.toml
```

`results.txt` is the captured stdout of that run (loadavg printed first).
The probe installs the counting allocator from
`crates/scode-bench/src/alloc_tracker.rs` via `#[path]`, uses in-run oracles
(memcpy/memcmp/memchr/hash), and prints `CHECK` differential lines that must
all show zero mismatches / true. Scratch copies of candidate algorithms live
in `src/cand.rs` (utf16 SWAR consume, split/hash replicas, hand JSON writer,
presized text/slice, CDC fold rate, fx-hasher replica).

Ropey `simd` feature A/B (`ropey-ab/`): build once with the committed
`Cargo.toml` (`features = ["simd", "cr_lines"]`, output `simd_on.txt`), then
remove `"simd", ` from the features list, rebuild, run again (`simd_off.txt`):

```sh
cp Cargo.lock research/probes/w29-perf-doc-proto/ropey-ab/
cargo run --release --manifest-path research/probes/w29-perf-doc-proto/ropey-ab/Cargo.toml
```