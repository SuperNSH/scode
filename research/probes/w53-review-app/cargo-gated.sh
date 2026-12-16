#!/usr/bin/env bash
# Usage: cargo-gated.sh <log-name> <cargo args...>
# Blocks while a sibling cargo/rustc is running or MemAvailable < 3 GiB; never /tmp.
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"
export TMPDIR=$HOME/cache/tmp
export CARGO_TARGET_DIR=$HOME/cache/w53-review-app-target
export CARGO_BUILD_JOBS=3
name="$1"; shift
log="$HOME/cache/w53-logs/$name.txt"
waited=0
while :; do
  sib=$(pgrep -x cargo | grep -v "^$$" | wc -l)
  avail=$(awk '/MemAvailable/ {print int($2/1048576)}' /proc/meminfo)
  if [ "$sib" -eq 0 ] && [ "$avail" -ge 3 ]; then break; fi
  if [ $((waited % 60)) -eq 0 ]; then echo "[$(date +%T)] waiting: sibling_cargo=$sib avail_gib=$avail" >> "$log"; fi
  sleep 5; waited=$((waited+5))
done
echo "[$(date +%T)] start: $*" >> "$log"
"$@" >> "$log" 2>&1
rc=$?
echo "[$(date +%T)] exit $rc" >> "$log"
exit $rc
