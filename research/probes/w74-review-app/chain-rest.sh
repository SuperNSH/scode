#!/usr/bin/env bash
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
"$here/chain-w74.sh"
"$here/chain-red.sh"
