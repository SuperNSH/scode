#!/bin/bash
# pgo.sh — PGO experiment (W29 xcut, item 1). Steps, each logged with timestamps:
#   1. instrumented build  (RUSTFLAGS=-C profile-generate=$PGO_DIR)
#   2. training run        (LLVM_PROFILE_FILE=... scode-bench --all, the full harness)
#   3. llvm-profdata merge
#   4. optimized build     (RUSTFLAGS=-C profile-use=$PGO_DIR/merged.profdata)
#   5. two harness runs    (cargo run --release -p scode-bench -- --all --audit)
# Training and evaluation use the same harness: the result is an upper bound for
# these scenarios, not a prediction for the real app (said in the report).
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"
export TMPDIR=$HOME/cache/tmp
export CARGO_TARGET_DIR=$HOME/cache/w29-xcut-target
export CARGO_BUILD_JOBS=4
out=$HOME/cache/w29-xcut/runs
mkdir -p "$out"
cd /home/thragg/nsh/scode || exit 9
HOST=$(rustc -vV | sed -n 's/^host: //p')
PROFDATA="$(rustc --print sysroot)/lib/rustlib/$HOST/bin/llvm-profdata"
PGO_DIR=$HOME/cache/w29-xcut/pgo-$(date +%H%M%S)
mkdir -p "$PGO_DIR"
name=pgo
{
echo "EXP=$name PGO_DIR=$PGO_DIR PROFDATA=$PROFDATA"
"$PROFDATA" --version | head -2
echo "gen-build-start $(date +%T)"; uptime
SECONDS=0
RUSTFLAGS="-C profile-generate=$PGO_DIR" cargo build --release -p scode-bench 2>&1 | tee "$out/$name-build-gen.log" | grep -cE '^[[:space:]]+Compiling' | sed 's/^/compiling-lines=/'
echo "gen-build-exit=${PIPESTATUS[0]} gen-build-seconds=$SECONDS"
echo "gen-build-end $(date +%T)"; uptime
cp "$CARGO_TARGET_DIR/release/scode-bench" "$HOME/cache/w29-xcut/bin/scode-bench-pgo-gen"
echo "train-start $(date +%T)"; uptime
LLVM_PROFILE_FILE="$PGO_DIR/default_%m_%p.profraw" RUSTFLAGS="-C profile-generate=$PGO_DIR" cargo run --release -p scode-bench -- --all --json "$out/$name-train.json"
echo "train-exit=$?"
echo "train-end $(date +%T)"; uptime
ls -l "$PGO_DIR"/*.profraw | wc -l
du -sh "$PGO_DIR"
echo "merge-start $(date +%T)"
"$PROFDATA" merge -o "$PGO_DIR/merged.profdata" "$PGO_DIR"/*.profraw
echo "merge-exit=$?"
"$PROFDATA" show --counts --all-functions "$PGO_DIR/merged.profdata" 2>/dev/null | grep -c '^  Name:' | sed 's/^/profiled-functions=/'
echo "use-build-start $(date +%T)"; uptime
SECONDS=0
RUSTFLAGS="-C profile-use=$PGO_DIR/merged.profdata" cargo build --release -p scode-bench 2>&1 | tee "$out/$name-build-use.log" | grep -cE '^[[:space:]]+Compiling' | sed 's/^/compiling-lines=/'
echo "use-build-exit=${PIPESTATUS[0]} use-build-seconds=$SECONDS"
echo "use-build-end $(date +%T)"; uptime
grep -iE 'warning.*(profile|profdata)|error' "$out/$name-build-use.log" | head -5
cp "$CARGO_TARGET_DIR/release/scode-bench" "$HOME/cache/w29-xcut/bin/scode-bench-pgo"
ls -l --time-style=+%T "$CARGO_TARGET_DIR/release/scode-bench"
size "$CARGO_TARGET_DIR/release/scode-bench" 2>/dev/null | tail -1
for n in 1 2; do
  echo "run-$n-start $(date +%T)"; uptime
  RUSTFLAGS="-C profile-use=$PGO_DIR/merged.profdata" cargo run --release -p scode-bench -- --all --audit --json "$out/$name-$n.json"
  echo "run-$n-exit=$?"
  echo "run-$n-end $(date +%T)"; uptime
done
} > "$out/$name.log" 2>&1
echo "DONE $name"
tail -n 4 "$out/$name.log"
