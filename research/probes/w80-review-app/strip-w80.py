#!/usr/bin/env python3
# Removes the w80 group from a copy of the probe's main.rs (the base build).
import sys

p = sys.argv[1]
s = open(p).read()
blocks = [
    '#[cfg(feature = "w71")]\nmod w80;\n',
    'pub use scode_app_seam::w80_seam as seam80;\n',
    '    #[cfg(feature = "w71")]\n'
    '    if only.as_deref().is_some_and(|o| o.contains("w80")) {\n'
    '        w80::run_all(&mut failures, &only);\n'
    '    }\n',
]
for b in blocks:
    assert s.count(b) == 1, b
    s = s.replace(b, "")
assert "w80" not in s, [line for line in s.splitlines() if "w80" in line]
open(p, "w").write(s)
print("w80 stripped from", p)
