#!/usr/bin/env bash
# Copies this probe (sources, seams, fuzz) into ROOT (the pinned HEAD worktree) so the relative
# path dependencies (../../../../crates) resolve to the audited tree.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=${ROOT:-/home/thragg/cache/w84-review-app-head}
dst="$root/research/probes/w84-review-app"
mkdir -p "$dst"
rsync -a --delete "$here/probe/" "$dst/probe/"
rsync -a --delete "$here/seam/" "$dst/seam/"
rsync -a --delete "$here/seam-src/" "$dst/seam-src/"
rsync -a --delete "$here/fuzz/" "$dst/fuzz/"
cp "$here/make-seam.sh" "$here/make-watch-seam.sh" "$here/willrename_slow.py" "$dst/"
echo "synced -> $dst ($(git -C "$root" rev-parse --short HEAD))"
