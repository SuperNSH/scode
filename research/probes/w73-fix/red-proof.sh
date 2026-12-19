#!/usr/bin/env bash
# Red proof: the W72 + W73 (+ earlier) probe groups built against the pre-fix tree
# (HEAD before the fix, f1ed6fe) in a scratch worktree under $HOME/cache, seam from
# the base's crates/scode-app/src; the worktree is removed before exit.
set -uo pipefail
root=${1:-/home/thragg/nsh/scode-wt-w73-fix}
shift
base_rev=${1:-f1ed6fe}
shift
here=$(cd "$(dirname "$0")" && pwd)
base=$HOME/cache/w73-fix-base
g="$here/cargo-gated.sh"
log="$here/logs"
export TMPDIR=$HOME/cache/tmp
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$HOME/cache/w73-fix-target}
T=$CARGO_TARGET_DIR
cd "$root"
rm -rf "$base"
git worktree prune
git worktree add --detach "$base" "$base_rev" > "$log/red-worktree.txt" 2>&1 || exit 1
echo "base=$base_rev ($(git -C "$root" log -1 --format=%s "$base_rev"))" >> "$log/red-worktree.txt"
bp="$base/research/probes/w73-fix"
mkdir -p "$bp/seam" "$bp/logs"
cp -r "$here/probe" "$here/seam-src" "$here/make-seam.sh" "$here/make-watch-seam.sh" "$bp/"
cp "$here/seam/Cargo.toml" "$here/seam/.gitignore" "$bp/seam/"
python3 - "$bp/seam-src/w55_seam.rs" "$bp/seam/Cargo.toml" <<'PY'
import sys
p = sys.argv[1]
s = open(p).read()
s = s.replace("cookie: None,\n", "")
s = s.replace('            crate::state::MovePrompt::Held => "held".to_string(),\n', "")
old = """    crate::poll::process_fs_batch(&mut state, project, &batch, &mut out);
    out
}"""
new = """    let _ = &batch;
    for (kind, path, old) in events {
        crate::poll::process_fs_event(&mut state, project, *kind, path, old.as_deref(), &mut out);
    }
    out
}"""
assert s.count(old) == 1
s = s.replace(old, new)
start = s.index("/// Bounded move scans run for the project so far")
end = s.index("pub fn queue_batch(")
s = s[:start] + s[end:]
start = s.index("        fn read_range(&self, path: &Path, offset: u64, len: usize)")
end = s.index("        fn write_atomic(", start)
s = s[:start] + s[end:]
open(p, "w").write(s)
c = open(sys.argv[2]).read().replace('unicode-normalization = "=0.1.26"\n', "")
open(sys.argv[2], "w").write(c)
PY
"$bp/make-seam.sh" "$base" > "$log/red-seam.txt" 2>&1
"$bp/make-watch-seam.sh" "$base" >> "$log/red-seam.txt" 2>&1
"$g" red-build cargo build --release --offline --features w71 --manifest-path "$bp/probe/Cargo.toml" || { git worktree remove --force "$base"; exit 1; }
cp "$T/release/w55-review-app-probe" "$T/release/w73-fix-red-probe"
for grp in "$@"; do
  : > "$log/red-$grp.txt"
  "$T/release/w73-fix-red-probe" "$grp" >> "$log/red-$grp.txt" 2>&1; echo "exit $?" >> "$log/red-$grp.txt"
done
git worktree remove --force "$base" >> "$log/red-worktree.txt" 2>&1
git worktree prune
echo done > "$log/red-done.txt"
