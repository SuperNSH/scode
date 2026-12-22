#!/usr/bin/env bash
# Pinned HEAD scratch worktree (the audited tree), so no build reads a moving main checkout and no
# test side effect (proptest-regressions) lands in crates/** of the main checkout. Removed before
# finishing.
set -uo pipefail
root=${ROOT:-/home/thragg/nsh/scode}
head=$HOME/cache/w86-review-app-head
here=$(cd "$(dirname "$0")" && pwd)
case "${1:-add}" in
  add)
    rev=${2:-52f3bc3}
    rm -rf "$head"; git -C "$root" worktree prune
    git -C "$root" worktree add --detach "$head" "$rev" >> "$here/logs/head-worktree.txt" 2>&1
    echo "head=$rev ($(git -C "$root" rev-parse "$rev"))" >> "$here/logs/head-worktree.txt"
    ;;
  remove)
    git -C "$root" worktree remove --force "$head" >> "$here/logs/head-worktree.txt" 2>&1
    git -C "$root" worktree prune
    echo "head worktree removed $(date +%T)" >> "$here/logs/head-worktree.txt"
    ;;
esac
