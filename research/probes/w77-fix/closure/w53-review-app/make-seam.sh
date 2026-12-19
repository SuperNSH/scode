#!/usr/bin/env bash
# W55 closure copy of research/probes/w53-review-app/make-seam.sh: builds seam/ = crates/scode-app/src
# (verbatim copy, HEAD) + two appended lines in lib.rs (`#[doc(hidden)] pub mod w53_seam;`) +
# seam-src/w53_seam.rs. Read-only on crates/**. Usage: make-seam.sh [repo-root]
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=${1:-$(cd "$here/../../../../.." && pwd)}
rm -rf "$here/seam/src"
mkdir -p "$here/seam/src"
cp -r "$root/crates/scode-app/src/." "$here/seam/src/"
cp "$here/seam-src/w53_seam.rs" "$here/seam/src/w53_seam.rs"
printf '\n#[doc(hidden)]\npub mod w53_seam;\n' >> "$here/seam/src/lib.rs"
echo "seam rebuilt from $root/crates/scode-app/src at $(git -C "$root" rev-parse --short HEAD)"
echo "diff vs crates (expected: only lib.rs tail + new file):"
diff -rq "$root/crates/scode-app/src" "$here/seam/src" || true
diff "$root/crates/scode-app/src/lib.rs" "$here/seam/src/lib.rs" || true
