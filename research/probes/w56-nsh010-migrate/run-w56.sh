#!/bin/bash
set -u
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"
export TMPDIR="$HOME/cache/tmp"
side=${1:?side base|rebased}
part=${2:?W41_PART}
pos=${3:-}
round=${4:-1}
gate=${5:-wait}
case "$side" in
  base) wt=$HOME/cache/w56-base; target=$HOME/cache/w56-base-target ;;
  rebased) wt=$HOME/cache/nsh-fork; target=$HOME/cache/nsh-fork-target ;;
  *) echo "bad side $side" >&2; exit 2 ;;
esac
out=$HOME/nsh/scode/research/probes/w56-nsh010-migrate/results
name=w56-$side-$part${pos:+-$pos}-r$round
log=$out/$name.log
load=$(cut -d' ' -f1 /proc/loadavg)
if [ "$gate" = wait ]; then
  deadline=$(( $(date +%s) + 600 ))
  while ! awk -v l="$load" 'BEGIN{exit !(l+0 < 3.0)}'; do
    if [ "$(date +%s)" -ge "$deadline" ]; then
      echo "load_gate_timeout load=$load" >> "$log"
      echo "LOAD GATE TIMEOUT $name load=$load"
      exit 3
    fi
    sleep 15
    load=$(cut -d' ' -f1 /proc/loadavg)
  done
fi
{
  echo "side=$side part=$part headline_pos=${pos:-all} round=$round gate=$gate"
  echo "head=$(git -C "$wt" rev-parse HEAD) dirty=$(git -C "$wt" status --short | tr '\n' ';')"
  echo "command: cd $wt && W41_PART=$part W41_HEADLINE_POS=$pos W41_FIXTURES=$HOME/cache/w41-fixtures CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 cargo test --release -p nsh-base --test base w41_replay --target-dir $target -j 4 --locked --offline -- --ignored --nocapture"
  echo "free_m_before:"
  free -m | head -2
  echo "uptime_before: $(uptime)"
} > "$log" 2>&1
cd "$wt" && W41_PART=$part W41_HEADLINE_POS=$pos W41_FIXTURES=$HOME/cache/w41-fixtures \
  CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 \
  cargo test --release -p nsh-base --test base w41_replay --target-dir "$target" -j 4 --locked --offline -- --ignored --nocapture >> "$log" 2>&1
rc=$?
{
  echo "exit_code=$rc"
  echo "uptime_after: $(uptime)"
} >> "$log" 2>&1
echo "== $name rc=$rc"
grep -E '^W41RESULT|^W41SPECIAL|^load_avg|^uptime_|^exit_code|^head=' "$log"
exit $rc
