#!/usr/bin/env bash
# Every cargo call of this package takes this package's own cargo lock (flock: this agent's calls
# never overlap, whatever script issues them) and waits for >= 2.5 GiB MemAvailable; the W87 wave
# allows the sibling package's cargo in parallel (CARGO_BUILD_JOBS=2 here); never /tmp
# (TMPDIR=$HOME/cache/tmp), rustc wrapper off.
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"
export TMPDIR=$HOME/cache/tmp
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-/home/thragg/cache/w87-project-target}
export CARGO_BUILD_RUSTC_WRAPPER=
export CARGO_BUILD_JOBS=2
name="$1"; shift
here=$(cd "$(dirname "$0")" && pwd)
log="$here/logs/$name.txt"
mkdir -p "$here/logs" "$TMPDIR"
exec 9>"$HOME/cache/w87-project.cargo.lock"
flock 9
waited=0
while :; do
  avail10=$(awk '/MemAvailable/ {print int($2/1048576*10)}' /proc/meminfo)
  if [ "$avail10" -ge 25 ]; then break; fi
  if [ $((waited % 60)) -eq 0 ]; then
    echo "[$(date +%T)] waiting: avail_gib=$((avail10 / 10)).$((avail10 % 10)) sibling_cargo=$(pgrep -x cargo | wc -l) rustc=$(pgrep -x rustc | wc -l)" >> "$log"
  fi
  sleep 5; waited=$((waited+5))
done
echo "[$(date +%T)] start: $* (sibling_cargo=$(pgrep -x cargo | wc -l) rustc=$(pgrep -x rustc | wc -l) avail_gib=$((avail10 / 10)).$((avail10 % 10)))" >> "$log"
"$@" >> "$log" 2>&1
rc=$?
echo "[$(date +%T)] exit $rc" >> "$log"
exit $rc
