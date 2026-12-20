#!/usr/bin/env bash
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
"$here/red-proof.sh" aa128b4 red
