#!/usr/bin/env bash
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
RED_UNITS=0 "$here/red-proof.sh" 301fd58 w75 w74
"$here/guards.sh"
"$here/fuzz.sh"
"$here/closure.sh"
