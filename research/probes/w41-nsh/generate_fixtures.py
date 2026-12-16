#!/usr/bin/env python3
"""W41 fixtures: the supercode-optimizations brief generator, verbatim logic,
target directory from argv[1] (never /tmp)."""
import json, sys
from pathlib import Path

root = Path(sys.argv[1])
root.mkdir(parents=True, exist_ok=True)
MiB = 1024 * 1024

def fixture(name, size, width):
    assert size % width == 0, (size, width)
    line = b"let value = 1; // ".ljust(width - 1, b"x")
    assert len(line) == width - 1
    path = root / name
    with path.open("wb") as out:
        block = (line + b"\n") * min(512, size // width)
        full, extra = divmod(size, len(block))
        for _ in range(full):
            out.write(block)
        out.write(block[:extra])
        out.seek(-1, 2)
        out.write(b" ")
    assert path.stat().st_size == size, (name, path.stat().st_size)

cases = []
for size, width in [(128 * 1024, 64), (MiB, 64), (10 * MiB, 64), (10 * MiB, 1024), (10 * MiB, 10 * MiB)]:
    name = f"edit-{size}-{width}.js"
    fixture(name, size, width)
    rows = size // width
    for row in sorted({0, rows // 2, rows - 1}):
        cases.append(dict(file=name, line0=row, utf16_column=7, actions=["insert:x", "backspace"], pairs=500))
(root / "tabs").mkdir(exist_ok=True)
for n in range(100):
    name = f"tabs/tab-{n:03}.js"
    fixture(name, MiB, 64)
    with (root / name).open("r+b") as out:
        out.seek(20)
        out.write(f"{n:03}".encode("ascii"))
(root / "replay.json").write_text(json.dumps(cases, indent=2))
print(root)
