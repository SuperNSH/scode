#!/usr/bin/env bash
# closure + reviewer groups + fuzz, strictly sequential (one cargo at a time).
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
bash "$here/run.sh" w72shapes w72editor
bash "$here/closure.sh"
bash "$here/run.sh" main w58 w60 w62 w64 w66 w71
bash "$here/fuzz.sh"
echo done > "$here/logs/chain1-done.txt"
