#!/usr/bin/env bash
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
"$here/run.sh"
"$here/mutate.sh"
"$here/specvscode/run.sh"
