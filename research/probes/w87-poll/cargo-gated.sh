#!/usr/bin/env bash
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"
export TMPDIR=$HOME/cache/tmp
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-/home/thragg/cache/w87-poll-target}
export CARGO_BUILD_RUSTC_WRAPPER=
export CARGO_BUILD_JOBS=2
name="$1"; shift
here=$(cd "$(dirname "$0")" && pwd)
log="$here/logs/$name.txt"
mkdir -p "$here/logs" "$TMPDIR"
exec 9>"$HOME/cache/w87-poll.cargo.lock"
flock 9
waited=0
while :; do
  avail=$(awk '/MemAvailable/ {print $2/1048576}' /proc/meminfo)
  if awk -v a="$avail" 'BEGIN { exit !(a >= 2.5) }'; then break; fi
  if [ $((waited % 60)) -eq 0 ]; then echo "[$(date +%T)] waiting: avail_gib=$avail" >> "$log"; fi
  sleep 5; waited=$((waited+5))
done
echo "[$(date +%T)] start: $*" >> "$log"
"$@" >> "$log" 2>&1
rc=$?
echo "[$(date +%T)] exit $rc" >> "$log"
exit $rc
