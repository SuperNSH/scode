#!/usr/bin/env bash
# TLC 5/5 on the repo specs (unchanged) + the W71 amendment copy + its mutation
# checks. Never /tmp: java's tmpdir is $TMPDIR.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
export TMPDIR=${TMPDIR:-$HOME/cache/tmp}
JAR=${TLA2TOOLS_JAR:-/home/thragg/nsh/scode/specs/tla/tla2tools.jar}
log="$here/../logs/tlc.txt"
: > "$log"
run() { java -Djava.io.tmpdir="$TMPDIR" -cp "$JAR" tlc2.TLC -cleanup -config "$1" "${1%.cfg}.tla" >> "$log" 2>&1; echo "[$(date +%T)] exit $? ($1)" >> "$log"; }
cd "$here"
for cfg in ./*.cfg; do
  echo "== $cfg" >> "$log"
  if [[ "$cfg" == *Moves.cfg ]]; then continue; fi
  run "$(basename "$cfg")"
done
echo "== SaveWatchMoves (amendment)" >> "$log"
run SaveWatchMoves.cfg
echo done > "$here/../logs/tlc-done.txt"
