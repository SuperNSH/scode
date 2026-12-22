#!/usr/bin/env bash
# Whole-workspace guards once (brief "Method, verdict, report"): workspace tests, clippy -D warnings,
# fmt --check, plus the touched crates with --ignored. Each command goes through cargo-gated.sh
# (one cargo at a time, >= 3 GiB MemAvailable, never /tmp). Logs in $HOME/cache/w55-logs, copied to logs/.
root=/home/thragg/nsh/scode
here=$(cd "$(dirname "$0")" && pwd)
cd "$root"
g="$here/cargo-gated.sh"
"$g" guards-workspace cargo test --workspace --no-fail-fast --offline
"$g" guards-clippy cargo clippy --workspace --all-targets --offline -- -D warnings
"$g" guards-fmt cargo fmt --all -- --check
"$g" guards-ignored cargo test -p scode-app -p scode-index -p scode-workspace -p scode-lsp --tests --offline -- --ignored
echo done >> "$HOME/cache/w55-logs/guards-done.txt"
