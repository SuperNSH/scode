#!/usr/bin/env bash
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=${1:-$(cd "$here/../../.." && pwd)}
rm -rf "$here/seam/src"
mkdir -p "$here/seam/src"
cp -r "$root/crates/scode-app/src/." "$here/seam/src/"
cp "$here/seam-src/w55_seam.rs" "$here/seam/src/w55_seam.rs"
cp "$here/seam-src/w74_seam.rs" "$here/seam/src/w74_seam.rs"
cp "$here/seam-src/w75_seam.rs" "$here/seam/src/w75_seam.rs"
cp "$here/seam-src/w76_seam.rs" "$here/seam/src/w76_seam.rs"
cp "$here/seam-src/w77_seam.rs" "$here/seam/src/w77_seam.rs"
cp "$here/seam-src/w78_seam.rs" "$here/seam/src/w78_seam.rs"
cp "$here/seam-src/w79_seam.rs" "$here/seam/src/w79_seam.rs"
cp "$here/seam-src/w80_seam.rs" "$here/seam/src/w80_seam.rs"
printf '\n#[doc(hidden)]\npub mod w55_seam;\n#[doc(hidden)]\npub mod w74_seam;\n#[doc(hidden)]\npub mod w75_seam;\n#[doc(hidden)]\npub mod w76_seam;\n#[doc(hidden)]\npub mod w77_seam;\n#[doc(hidden)]\npub mod w78_seam;\n#[doc(hidden)]\npub mod w79_seam;\n#[doc(hidden)]\npub mod w80_seam;\n' >> "$here/seam/src/lib.rs"
echo "seam rebuilt from $root/crates/scode-app/src at $(git -C "$root" rev-parse --short HEAD)"
diff -rq "$root/crates/scode-app/src" "$here/seam/src" || true
diff "$root/crates/scode-app/src/lib.rs" "$here/seam/src/lib.rs" || true
