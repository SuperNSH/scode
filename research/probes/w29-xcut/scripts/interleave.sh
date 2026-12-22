#!/bin/bash
# interleave.sh <rounds> <variant>... — run saved scode-bench binaries back-to-back
# (A-B-A-B) so every variant sees the same box state; one JSON + audit log per run.
export TMPDIR=$HOME/cache/tmp
out=$HOME/cache/w29-xcut/runs
rounds=$1; shift; tag=${TAG:-il}
cd /home/thragg/nsh/scode || exit 9
for r in $(seq 1 "$rounds"); do
  for v in "$@"; do
    bin=$HOME/cache/w29-xcut/bin/scode-bench-$v
    [ -x "$bin" ] || { echo "missing $bin"; continue; }
    echo "$tag-$v-$r start $(date +%T) $(uptime | sed 's/.*load average/load/')"
    "$bin" --all --audit --json "$out/$tag-$v-$r.json" > "$out/$tag-$v-$r.log" 2>&1
    echo "$tag-$v-$r exit=$? end $(date +%T) $(uptime | sed 's/.*load average/load/')"
  done
done
echo "INTERLEAVE DONE"
