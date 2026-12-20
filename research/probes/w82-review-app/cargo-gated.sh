#!/usr/bin/env bash
# Every cargo call waits for no sibling cargo/rustc (other agents) and >= 3 GiB MemAvailable; one
# cargo at a time, CARGO_BUILD_JOBS=3, never /tmp (TMPDIR=$HOME/cache/tmp), rustc wrapper off.
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"
export TMPDIR=$HOME/cache/tmp
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-/home/thragg/cache/w82-review-app-target}
export CARGO_BUILD_RUSTC_WRAPPER=
export CARGO_BUILD_JOBS=3
name="$1"; shift
here=$(cd "$(dirname "$0")" && pwd)
log="$here/logs/$name.txt"
mkdir -p "$here/logs" "$TMPDIR"
waited=0
while :; do
  sib=$(pgrep -x cargo | wc -l)
  rcc=$(pgrep -x rustc | wc -l)
  avail=$(awk '/MemAvailable/ {print int($2/1048576)}' /proc/meminfo)
  if [ "$sib" -eq 0 ] && [ "$rcc" -eq 0 ] && [ "$avail" -ge 3 ]; then break; fi
  if [ $((waited % 60)) -eq 0 ]; then echo "[$(date +%T)] waiting: sibling_cargo=$sib rustc=$rcc avail_gib=$avail" >> "$log"; fi
  sleep 5; waited=$((waited+5))
done
echo "[$(date +%T)] start: $*" >> "$log"
"$@" >> "$log" 2>&1
rc=$?
echo "[$(date +%T)] exit $rc" >> "$log"
exit $rc
