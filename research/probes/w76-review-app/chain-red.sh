#!/usr/bin/env bash
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
UNITS=1 "$here/red-proof.sh" "${BASE_REV:-301fd58}" red w76 w75 w74 w72shapes w72mispair w72follow w72reconcile w72editor w72watcher w72spec w73
