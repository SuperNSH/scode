#!/usr/bin/env bash
# Red-proof for the W51 and W52 regression tests on each merge's first parent.
# Scratch worktrees under $HOME/cache (never /tmp), one cargo at a time, >= 3 GiB free.
# Read-only on the repo checkout: the transplants happen inside the scratch worktrees only.
set -uo pipefail
root=/home/thragg/nsh/scode
here=$(cd "$(dirname "$0")" && pwd)
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"
export TMPDIR=$HOME/cache/tmp
export CARGO_TARGET_DIR=$HOME/cache/w53-review-app-red-target
export CARGO_BUILD_JOBS=3
base=$HOME/cache/w53-review-app-base
logdir=$HOME/cache/w53-logs
mkdir -p "$logdir" "$TMPDIR"

gate() {
  local waited=0
  while :; do
    local sib avail
    sib=$(pgrep -x cargo | wc -l)
    avail=$(awk '/MemAvailable/ {print int($2/1048576)}' /proc/meminfo)
    if [ "$sib" -eq 0 ] && [ "$avail" -ge 3 ]; then break; fi
    sleep 5; waited=$((waited+5))
  done
}

w51() {
  local sha=9c12d55
  gate
  git -C "$root" worktree remove --force "$base" >/dev/null 2>&1 || true
  git -C "$root" worktree add --detach "$base" "$sha" >/dev/null
  echo "worktree $base at $(git -C "$base" rev-parse --short HEAD)"
  cp "$root/crates/scode-app/tests/w51_fix_app.rs" "$base/crates/scode-app/tests/w51_fix_app.rs"
  python3 - "$root" "$base" <<'EOF'
import sys, re
root, base = sys.argv[1], sys.argv[2]
head = open(f"{root}/crates/scode-index/src/fff_engine.rs").read()
start = head.index("    #[test]\n    fn attack_list_dir_gitignore_negation_beats_info_exclude()")
end = head.index("    #[test]\n    fn watch_handle_drop_unregisters_sender()")
block = head[start:end]
old = open(f"{base}/crates/scode-index/src/fff_engine.rs").read()
assert "attack_list_dir_gitignore_negation" not in old
idx = old.rstrip().rfind("}")
new = old[:idx] + "\n" + block + "}\n"
open(f"{base}/crates/scode-index/src/fff_engine.rs", "w").write(new)
print("transplanted fff unit test")
EOF
  (cd "$base" && cargo test --offline -p scode-app --test w51_fix_app 2>&1 | grep -E "^test |test result|panicked at") > "$logdir/red-w51-app.txt" 2>&1
  echo "w51 app tests exit: $(grep -c 'test result' "$logdir/red-w51-app.txt") result lines"
  gate
  (cd "$base" && cargo test --offline -p scode-index --lib attack_list_dir_gitignore_negation_beats_info_exclude 2>&1 | tail -30) > "$logdir/red-w51-fff.txt" 2>&1
  git -C "$root" worktree remove --force "$base"
  echo "worktree removed: $(git -C "$root" worktree list | wc -l) worktrees"
}

w52() {
  local sha=2f274a0
  gate
  git -C "$root" worktree remove --force "$base" >/dev/null 2>&1 || true
  git -C "$root" worktree add --detach "$base" "$sha" >/dev/null
  echo "worktree $base at $(git -C "$base" rev-parse --short HEAD)"
  python3 - "$root" "$base" <<'EOF'
import sys
root, base = sys.argv[1], sys.argv[2]
head = open(f"{root}/crates/scode-app/src/poll.rs").read()
start = head.index("#[cfg(test)]\nmod w52_tests {")
block = head[start:]
shim = '''
fn process_fs_event(
    state: &mut AppState,
    project: ProjectHandle,
    kind: FsEventKind,
    path: &Path,
    old_path: Option<&Path>,
    _batch: Option<u64>,
    out: &mut Vec<AppEvent>,
) {
    super::process_fs_event(state, project, kind, path, old_path, out)
}
'''
marker = "    use std::path::Path;\n"
assert marker in block
block = block.replace(marker, marker + shim, 1)
old = open(f"{base}/crates/scode-app/src/poll.rs").read()
assert "w52_tests" not in old
open(f"{base}/crates/scode-app/src/poll.rs", "w").write(old.rstrip("\n") + "\n\n" + block)
hw = open(f"{root}/crates/scode-workspace/src/watch.rs").read()
ws = hw.index("    #[test]\n    fn w52_queue_overflow_demand_surfaces_as_rescan_needed()")
we = hw.index("    #[test]\n    fn coalesce_create_delete_burst_is_not_quadratic()")
wblock = hw[ws:we]
ow = open(f"{base}/crates/scode-workspace/src/watch.rs").read()
assert "w52_queue_overflow" not in ow
idx = ow.rstrip().rfind("}")
open(f"{base}/crates/scode-workspace/src/watch.rs", "w").write(ow[:idx] + "\n" + wblock + "}\n")
print("transplanted w52 tests (batch arg shimmed) + watch overflow test")
EOF
  (cd "$base" && cargo test --offline -p scode-app --lib w52_ 2>&1 | tail -40) > "$logdir/red-w52-poll.txt" 2>&1
  echo "w52 poll tests exit: $(grep -c 'test result' "$logdir/red-w52-poll.txt") result lines"
  gate
  (cd "$base" && cargo test --offline -p scode-workspace --lib w52_queue_overflow 2>&1 | tail -30) > "$logdir/red-w52-watch.txt" 2>&1
  git -C "$root" worktree remove --force "$base"
  echo "worktree removed: $(git -C "$root" worktree list | wc -l) worktrees"
}

case "${1:-all}" in
  w51) w51 ;;
  w52) w52 ;;
  all) w51; w52 ;;
esac
