#!/usr/bin/env bash
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
"$here/guards.sh"
"$here/fuzz.sh"
"$here/closure.sh"
