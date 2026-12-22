#!/usr/bin/env bash
# Whole-workspace guards once (brief "Method, verdict, report"): workspace tests, clippy -D warnings, fmt --check,
# plus the four touched crates with --ignored. One cargo at a time, >= 3 GiB free, never /tmp.
root=/home/thragg/nsh/scode
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"
export TMPDIR=$HOME/cache/tmp
export CARGO_TARGET_DIR=$HOME/cache/w53-review-app-target
export CARGO_BUILD_JOBS=3
log=$HOME/cache/w53-logs
gate() { while :; do s=$(pgrep -x cargo | wc -l); a=$(awk '/MemAvailable/ {print int($2/1048576)}' /proc/meminfo); [ "$s" -eq 0 ] && [ "$a" -ge 3 ] && break; sleep 5; done; }
cd "$root"
run() { name=$1; shift; gate; echo "[$(date +%T)] start: $*" >> "$log/$name.txt"; "$@" >> "$log/$name.txt" 2>&1; echo "[$(date +%T)] exit $?" >> "$log/$name.txt"; }
run guards-workspace cargo test --workspace --no-fail-fast
run guards-clippy cargo clippy --workspace --all-targets -- -D warnings
run guards-fmt cargo fmt --all -- --check
run guards-ignored cargo test -p scode-app -p scode-index -p scode-workspace -p scode-lsp --tests -- --ignored
echo done >> "$log/guards-done.txt"
