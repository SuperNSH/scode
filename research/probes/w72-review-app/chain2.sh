#!/usr/bin/env bash
# red proof on the merge's first parent, green run of the same tests at HEAD,
# ignored tests (debug) + scode-app release ignored; one cargo at a time.
set -uo pipefail
root=/home/thragg/nsh/scode
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
cd "$root"
bash "$here/red-proof.sh" "$root"
"$g" green-unit-app cargo test --offline -p scode-app --lib w71_
"$g" green-unit-workspace cargo test --offline -p scode-workspace --lib w71_
"$g" guards-ignored cargo test -p scode-app -p scode-index -p scode-workspace -p scode-lsp --tests --offline -- --ignored
"$g" guards-ignored-release cargo test -p scode-app --release --tests --offline -- --ignored
echo done > "$here/logs/chain2-done.txt"
