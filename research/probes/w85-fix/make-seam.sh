#!/usr/bin/env bash
# The seam = the audited tree's crates/scode-app/src + this probe's seam files; w82_poll_seam.rs and
# w84_poll_seam.rs are appended to the copy of poll.rs (private access to FsBatch; the W83-only
# helpers of w84_poll_seam.rs sit behind the seam crate's `w83` feature, so the same files compile
# on a pre-W83 base). STRIP=w82 removes the w82 seams (bases where that poll seam does not
# compile); STRIP=w80 also drops the w80 group (bases older than W79: no DocumentClosed).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=${1:-$(cd "$here/../../.." && pwd)}
rm -rf "$here/seam/src"
mkdir -p "$here/seam/src"
cp -r "$root/crates/scode-app/src/." "$here/seam/src/"
for f in w55 w74 w75 w76 w77 w78 w79; do cp "$here/seam-src/${f}_seam.rs" "$here/seam/src/"; done
if [ "${STRIP:-}" != "w80" ]; then
  cp "$here/seam-src/w80_seam.rs" "$here/seam/src/w80_seam.rs"
  printf '\n#[doc(hidden)]\npub mod w80_seam;\n' >> "$here/seam/src/lib.rs"
fi
if [ "${STRIP:-}" != "w80" ] && [ "${STRIP:-}" != "w82" ]; then
  cp "$here/seam-src/w82_seam.rs" "$here/seam/src/w82_seam.rs"
  cat "$here/seam-src/w82_poll_seam.rs" >> "$here/seam/src/poll.rs"
  printf '\n#[doc(hidden)]\npub mod w82_seam;\n#[doc(hidden)]\npub use crate::poll::w82_poll_seam;\n' >> "$here/seam/src/lib.rs"
fi
cp "$here/seam-src/w84_seam.rs" "$here/seam/src/w84_seam.rs"
cat "$here/seam-src/w84_poll_seam.rs" >> "$here/seam/src/poll.rs"
printf '\n#[doc(hidden)]\npub mod w84_seam;\n#[doc(hidden)]\npub use crate::poll::w84_poll_seam;\n' >> "$here/seam/src/lib.rs"
printf '\n#[doc(hidden)]\npub mod w55_seam;\n#[doc(hidden)]\npub mod w74_seam;\n#[doc(hidden)]\npub mod w75_seam;\n#[doc(hidden)]\npub mod w76_seam;\n#[doc(hidden)]\npub mod w77_seam;\n#[doc(hidden)]\npub mod w78_seam;\n#[doc(hidden)]\npub mod w79_seam;\n' >> "$here/seam/src/lib.rs"
echo "seam rebuilt from $root/crates/scode-app/src at $(git -C "$root" rev-parse --short HEAD)"
diff -rq "$root/crates/scode-app/src" "$here/seam/src" || true
