#!/usr/bin/env bash
set -uo pipefail
root=/home/thragg/nsh/scode-wt-w71-pairing
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
cd "$root"
"$g" guards-workspace cargo test --workspace --no-fail-fast --offline
"$g" guards-clippy cargo clippy --workspace --all-targets --offline -- -D warnings
"$g" guards-fmt cargo fmt --all -- --check
"$g" guards-ignored cargo test -p scode-app -p scode-index -p scode-workspace -p scode-lsp --tests --offline -- --ignored
echo done > "$here/logs/guards-done.txt"
