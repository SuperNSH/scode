#!/usr/bin/env python3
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

p = sys.argv[2]
s = open(p).read()
start = s.index("    fn read_range(&self, path: &Path, offset: u64, len: usize)")
end = s.index("    fn write_atomic(", start)
s = s[:start] + s[end:]
open(p, "w").write(s)

c = open(sys.argv[3]).read().replace('unicode-normalization = "=0.1.26"\n', "")
open(sys.argv[3], "w").write(c)

p = sys.argv[4]
s = open(p).read()
s = s.replace("scode_workspace::IDENTITY_EDGE_BYTES", "W74_EDGE_BYTES")
s = s.replace("use super::*;\n", "use super::*;\nconst W74_EDGE_BYTES: usize = 64 * 1024;\n", 1)
open(p, "w").write(s)
