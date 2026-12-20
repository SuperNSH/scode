#!/usr/bin/env bash
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
export TMPDIR=${TMPDIR:-$HOME/cache/tmp}
JAR=${TLA2TOOLS_JAR:-/home/thragg/nsh/scode/specs/tla/tla2tools.jar}
log="$here/../../logs/tlc-specvscode.txt"
: > "$log"
cd "$here"
java -Djava.io.tmpdir="$TMPDIR" -cp "$JAR" tlc2.TLC -cleanup -config SaveWatchMovesCheck.cfg SaveWatchMovesCheck.tla >> "$log" 2>&1
echo "exit $?" >> "$log"
echo done > "$here/../../logs/tlc-specvscode-done.txt"
