#!/usr/bin/env python3
# Removes the w82 group (and, with STRIP=w80, the w80 group too) from a copy of the probe's
# main.rs: the base build of a tree that predates the group's seams.
import sys

strip_w80 = len(sys.argv) > 2 and sys.argv[2] == "w80"
p = sys.argv[1]
s = open(p).read()
blocks = [
    '#[cfg(feature = "w71")]\nmod w82;\n',
    'pub use scode_app_seam::w82_seam as seam82;\n',
    'pub use scode_app_seam::w82_poll_seam as seam82poll;\n',
    '    #[cfg(feature = "w71")]\n'
    '    if only.as_deref().is_some_and(|o| o == "w82") {\n'
    '        w82::run_all(&mut failures);\n'
    '    }\n',
]
if strip_w80:
    blocks += [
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
assert "w82" not in s, [line for line in s.splitlines() if "w82" in line]
if strip_w80:
    assert "w80" not in s, [line for line in s.splitlines() if "w80" in line]
open(p, "w").write(s)
print("w82%s stripped from %s" % ("+w80" if strip_w80 else "", p))
