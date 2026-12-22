import pathlib, sys
root = pathlib.Path.home() / "cache/w29-bind/fixture"
(root / "src").mkdir(parents=True, exist_ok=True)
(root / "perf").mkdir(parents=True, exist_ok=True)
(root / "src/lib.rs").write_text("fn helper() {}\nfn lib_only() {}\n")
(root / "src/main.rs").write_text("fn main() { helper(); }\nfn other() {}\n")
(root / "data.json").write_text('{\"a\": 1}\n')
lines = "".join(f"fn f{i}() {{ helper(); }}\n" for i in range(10000))
(root / "perf/big.rs").write_text(lines)
print("fixture at", root, "big bytes", len(lines.encode()))
