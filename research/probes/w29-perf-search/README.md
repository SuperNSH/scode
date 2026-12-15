# w29-perf-search probe

One command re-runs every number in `research/notes/w29-perf-search.md` (micro tables plus the gated 100k/10k direct runs):

```sh
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"; export TMPDIR=$HOME/cache/tmp; export CARGO_TARGET_DIR=$HOME/cache/perf-shared; export CARGO_BUILD_JOBS=4; W29_TREE100K=1 cargo run --offline --release --manifest-path research/probes/w29-perf-search/Cargo.toml
```

Fixtures are generated under `$HOME/cache/w29-perf-search/fixtures/` (2,000 small text files, 300 structural files, 100k text files and 10k structural files when `W29_TREE100K=1`); nothing is written to the repo except build artifacts in the shared cargo target dir. The probe includes `crates/scode-bench/src/alloc_tracker.rs` by absolute path (main checkout `/home/thragg/nsh/scode`) as its counting allocator, per `research/briefs/W29-common.md`.