#!/bin/sh
set -eu
cd "$(dirname "$0")"
JAR="${TLA2TOOLS_JAR:-./tla2tools.jar}"
[ -f "$JAR" ] || { echo "missing $JAR (download tla2tools.jar)"; exit 2; }
fail=0
for cfg in ./*.cfg; do
  spec="${cfg%.cfg}.tla"
  echo "== $spec"
  if ! java -cp "$JAR" tlc2.TLC -cleanup -config "$cfg" "$spec"; then fail=1; fi
done
exit "$fail"
