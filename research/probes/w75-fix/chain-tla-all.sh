#!/usr/bin/env bash
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
"$here/tla/specvscode/run.sh"
"$here/tla/run.sh"
"$here/tla/mutate.sh"
