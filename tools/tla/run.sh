#!/bin/sh
# Run every TLA+ config under specs/tla. Requires java 17+ and tla2tools.jar.
set -eu
exec "$(dirname "$0")/../../specs/tla/run.sh" "$@"
