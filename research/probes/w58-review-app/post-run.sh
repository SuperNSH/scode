#!/usr/bin/env bash
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
while [ ! -f "$here/logs/closure-done.txt" ]; do
  if [ ! -f "$here/logs/closure.pid" ] || ! kill -0 "$(cat "$here/logs/closure.pid")" 2>/dev/null; then
    # parent bash -c may remain; check closure.sh process
    pgrep -f "bash $here/closure.sh" >/dev/null || break
  fi
  sleep 5
done
date +%T > "$here/logs/post-stages.txt"
echo guards >> "$here/logs/post-stages.txt"
bash "$here/guards.sh"
date +%T >> "$here/logs/post-stages.txt"
echo fuzz >> "$here/logs/post-stages.txt"
bash "$here/fuzz.sh"
date +%T >> "$here/logs/post-stages.txt"
echo red-proof >> "$here/logs/post-stages.txt"
bash "$here/red-proof.sh"
date +%T >> "$here/logs/post-stages.txt"
echo done > "$here/logs/post-done.txt"
