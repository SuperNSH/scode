#!/bin/bash
# exp.sh <name> [--no-build]
# Experiment-specific variables (RUSTFLAGS, CARGO_PROFILE_RELEASE_LTO, ...) come from the caller's
# environment; one variable at a time. Builds scode-bench (timed), then runs the full 18-row
# harness twice with --audit and --json, recording uptime around every step.
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"
export TMPDIR=$HOME/cache/tmp
export CARGO_TARGET_DIR=$HOME/cache/w29-xcut-target
export CARGO_BUILD_JOBS=4
name=$1
out=$HOME/cache/w29-xcut/runs
mkdir -p "$out"
cd /home/thragg/nsh/scode || exit 9
{
echo "EXP=$name"
echo "RUSTFLAGS='${RUSTFLAGS:-}' CARGO_PROFILE_RELEASE_LTO='${CARGO_PROFILE_RELEASE_LTO:-}' CARGO_PROFILE_RELEASE_PANIC='${CARGO_PROFILE_RELEASE_PANIC:-}' CARGO_PROFILE_RELEASE_CODEGEN_UNITS='${CARGO_PROFILE_RELEASE_CODEGEN_UNITS:-}'"
if [ "$2" != "--no-build" ]; then
  echo "build-start $(date +%T)"; uptime
  SECONDS=0
  cargo build --release -p scode-bench 2>&1 | tee "$out/$name-build.log" | grep -cE '^[[:space:]]+Compiling' | sed 's/^/compiling-lines=/'
  echo "build-exit=${PIPESTATUS[0]} build-seconds=$SECONDS"
  echo "build-end $(date +%T)"; uptime
fi
ls -l --time-style=+%T "$CARGO_TARGET_DIR/release/scode-bench"
size "$CARGO_TARGET_DIR/release/scode-bench" 2>/dev/null | tail -1
for n in 1 2; do
  echo "run-$n-start $(date +%T)"; uptime
  cargo run --release -p scode-bench -- --all --audit --json "$out/$name-$n.json"
  echo "run-$n-exit=$?"
  echo "run-$n-end $(date +%T)"; uptime
done
} > "$out/$name.log" 2>&1
echo "DONE $name"
tail -n 4 "$out/$name.log"
