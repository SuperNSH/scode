#!/usr/bin/env bash
# The seam = the audited tree's crates/scode-app/src + this probe's seam files; w82_poll_seam.rs is
# appended to the copy of poll.rs (private access to FsBatch for the collision injection and the
# chain search). STRIP=w82 removes the w82 seams (bases where the poll seam does not compile);
# STRIP=w80 removes the w80 + w82 groups (bases older than W79: no DocumentClosed).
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
if [ "${STRIP:-}" != "w80" ]; then
  cp "$here/seam-src/w80_seam.rs" "$here/seam/src/w80_seam.rs"
  printf '\n#[doc(hidden)]\npub mod w80_seam;\n' >> "$here/seam/src/lib.rs"
fi
if [ -z "${STRIP:-}" ]; then
  cp "$here/seam-src/w82_seam.rs" "$here/seam/src/w82_seam.rs"
  cat "$here/seam-src/w82_poll_seam.rs" >> "$here/seam/src/poll.rs"
  printf '\n#[doc(hidden)]\npub mod w82_seam;\n#[doc(hidden)]\npub use crate::poll::w82_poll_seam;\n' >> "$here/seam/src/lib.rs"
fi
printf '\n#[doc(hidden)]\npub mod w55_seam;\n#[doc(hidden)]\npub mod w74_seam;\n#[doc(hidden)]\npub mod w75_seam;\n#[doc(hidden)]\npub mod w76_seam;\n#[doc(hidden)]\npub mod w77_seam;\n#[doc(hidden)]\npub mod w78_seam;\n#[doc(hidden)]\npub mod w79_seam;\n' >> "$here/seam/src/lib.rs"
echo "seam rebuilt from $root/crates/scode-app/src at $(git -C "$root" rev-parse --short HEAD)"
diff -rq "$root/crates/scode-app/src" "$here/seam/src" || true
