#!/usr/bin/env bash
# Builds seam/ = crates/scode-app/src (verbatim copy of the working tree) + two appended
# lines in lib.rs (`#[doc(hidden)] pub mod w55_seam;`) + seam-src/w55_seam.rs. Read-only on crates/**.
# Usage: make-seam.sh [repo-root]   (default: the checkout this file lives in; the red-proof passes
# the scratch worktree so the seam is built from the parent's source)
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=${1:-$(cd "$here/../../.." && pwd)}
rm -rf "$here/seam/src"
mkdir -p "$here/seam/src"
cp -r "$root/crates/scode-app/src/." "$here/seam/src/"
cp "$here/seam-src/w55_seam.rs" "$here/seam/src/w55_seam.rs"
printf '\n#[doc(hidden)]\npub mod w55_seam;\n' >> "$here/seam/src/lib.rs"
echo "seam rebuilt from $root/crates/scode-app/src at $(git -C "$root" rev-parse --short HEAD)"
echo "diff vs crates (expected: only lib.rs tail + new file):"
diff -rq "$root/crates/scode-app/src" "$here/seam/src" || true
diff "$root/crates/scode-app/src/lib.rs" "$here/seam/src/lib.rs" || true
