# w29-perf-ws-index probe

Everything in `research/notes/w29-perf-ws-index.md` comes from this directory plus `hashbench.rs`. No fixture is copied: sections read the harness tree at `$HOME/cache/w6-bench-fixtures/index-100000-tree` (override with `W29_FIXTURE`).

One command rebuilds and reruns every number (build in scratch target, never `/tmp`):

```sh
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"
export TMPDIR=$HOME/cache/tmp CARGO_TARGET_DIR=$HOME/cache/perf-shared CARGO_BUILD_JOBS=4
mkdir -p $HOME/cache/tmp $HOME/cache/w29-perf-ws-index/probe-run
cp -r research/probes/w29-perf-ws-index/. $HOME/cache/w29-perf-ws-index/probe-run/
cd $HOME/cache/w29-perf-ws-index/probe-run
cargo build --release --offline
B=$CARGO_TARGET_DIR/release/w29probe
for m in walks collect fff ignore app quick save detect extras coalesce ignoreset watchstart latency; do $B $m; done
$B idle-none; $B idle-ws; $B idle-ignore-watch; $B idle-fff; $B idle-fff-watch
rustc -O --edition 2021 hashbench.rs -o $HOME/cache/w29-perf-ws-index/hashbench
$HOME/cache/w29-perf-ws-index/hashbench
```

Record 1-min load (`uptime`) before/after; if load > 3, treat p95 as untrusted (p50/min + oracle ratios only) — that was the case for all 2026-12-15 runs (load 4.8–16.2, sibling cargos).

Sections: `walks collect fff ignore app quick save detect extras coalesce ignoreset watchstart latency`, plus idle modes (10 s each). `Cargo.toml` path deps are absolute to this checkout (`/home/thragg/nsh/scode/crates/...`) per the W29 common rules; adjust if the checkout moves. `src/alloc_tracker.rs` is `crates/scode-bench/src/alloc_tracker.rs` installed as the probe's global allocator. `src/variants.rs` holds the measured scratch variants: arena collector, byte-wise `IgnoreSet` replica, walker replicas (all differential-asserted in-run). `hashbench.rs` is a standalone FNV-1a / lane8 / lane32x4 hash replica bench (no cargo needed). Idle voluntary-switch numbers are per-task sums from `/proc/<pid>/task/*/status` (the leader-only `/proc/self/status` counter undercounts — verified: idle modes show main-thread delta 1 while task-sum shows the watcher threads).