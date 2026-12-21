#!/usr/bin/env bash
# The per-agent verification of the brief on the fix tree, one cargo at a time through this
# package's gate: check, clippy (all targets, -D warnings), fmt --check, the crate's lib units, then
# the reviewer's w86 group on the fix tree (this package's sections first, the rest after).
set -uo pipefail
root=${ROOT:-/home/thragg/nsh/scode-wt-w87-project}
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
log="$here/logs"
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"
export TMPDIR=$HOME/cache/tmp
cd "$root"
: > "$log/chain-verify.txt"
"$g" check cargo check --offline -p scode-app; echo "check exit $?" >> "$log/chain-verify.txt"
"$g" clippy cargo clippy -p scode-app --all-targets --offline -- -D warnings; echo "clippy exit $?" >> "$log/chain-verify.txt"
cargo fmt -p scode-app -- --check > "$log/fmt.txt" 2>&1; echo "fmt exit $?" >> "$log/chain-verify.txt"
"$g" unit-lib cargo test --offline -p scode-app --lib; echo "unit-lib exit $?" >> "$log/chain-verify.txt"
TAG=fix W86_SECTIONS=loser,lsp "$here/run.sh" w86; echo "probe fix loser,lsp exit $?" >> "$log/chain-verify.txt"
TAG=fix-rest NOBUILD=1 W86_SECTIONS=chronology,search,real,saves "$here/run.sh" w86; echo "probe fix rest exit $?" >> "$log/chain-verify.txt"
echo "done $(date +%T)" >> "$log/chain-verify.txt"
