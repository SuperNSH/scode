#!/usr/bin/env bash
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=${1:-$(cd "$here/../../.." && pwd)}
out="$here/probe/src/watch_seam.rs"
python3 - "$root" "$out" <<'PY'
import sys
root, out = sys.argv[1], sys.argv[2]
text = open(f"{root}/crates/scode-workspace/src/watch.rs").read()
idx = text.index("\n#[cfg(test)]\nmod tests {")
text = text[:idx] + "\n"
text += """
impl Watcher {
    pub fn convert_probe(&mut self, events: Vec<notify_debouncer_full::DebouncedEvent>) -> WatchEvent {
        self.convert(Ok(events))
    }
}
"""
open(out, "w").write(text)
print("watch seam rebuilt from " + root + "/crates/scode-workspace/src/watch.rs")
PY
