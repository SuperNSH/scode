#!/usr/bin/env python3
# Prepares a copy of the probe's main.rs for a base build. No level: nothing is removed (a base
# that has the w82 poll seam, i.e. W79b and later, runs the w84 group too); STRIP=w82 removes the
# w84, w86 and w82 groups (the w84 group uses the w82 poll seam); STRIP=w80 also removes the w80 group
# (bases older than W79: no DocumentClosed).
import sys

level = sys.argv[2] if len(sys.argv) > 2 else ""
strip_w86 = level in ("w86", "groups", "w82", "w80")
strip_groups = level in ("groups", "w82", "w80")
strip_w82 = level in ("groups", "w82", "w80")
strip_seams = level in ("w82", "w80")
strip_w80 = level == "w80"
p = sys.argv[1]
s = open(p).read()
blocks = []
if strip_w86:
    blocks += [
        '#[cfg(feature = "w71")]\nmod w86;\n',
        '    #[cfg(feature = "w71")]\n    if only.as_deref().is_some_and(|o| o == "w86") {\n        w86::run_all(&mut failures);\n    }\n',
    ]
if strip_w82:
    blocks += [
        '#[cfg(feature = "w71")]\nmod w84;\n',
        'pub use scode_app_seam::w84_seam as seam84;\n',
        'pub use scode_app_seam::w84_poll_seam as seam84poll;\n',
        '    #[cfg(feature = "w71")]\n'
        '    if only.as_deref().is_some_and(|o| o == "w84") {\n'
        '        w84::run_all(&mut failures);\n'
        '    }\n',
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
if strip_w86:
    assert "mod w86;" not in s, [line for line in s.splitlines() if "w86;" in line]
if strip_w82:
    assert "w84" not in s, [line for line in s.splitlines() if "w84" in line]
    assert "w82" not in s, [line for line in s.splitlines() if "w82" in line]
if strip_w80:
    assert "w80" not in s, [line for line in s.splitlines() if "w80" in line]
open(p, "w").write(s)
print("%s stripped from %s" % (level if level else "nothing", p))
