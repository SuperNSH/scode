import re
src = open("crates/scode-lsp/tests/w30_regressions.rs").read()
tests = []
for m in re.finditer(r"#\[test\]\s*fn (\w+)\s*\(\) \{", src):
    name = m.group(1)
    start = m.end()
    depth = 1
    i = start
    while depth > 0 and i < len(src):
        if src[i] == "{":
            depth += 1
        elif src[i] == "}":
            depth -= 1
        i += 1
    tests.append((name, src[start:i]))
spawn_pat = re.compile(r"thread::spawn|thread::scope")
for name, body in tests:
    if spawn_pat.search(body):
        serial_pos = body.find("let _serial = serial();")
        first_spawn = min(m.start() for m in spawn_pat.finditer(body))
        ok = serial_pos != -1 and serial_pos < first_spawn
        print(f"{name}: spawns={len(spawn_pat.findall(body))} serial_ok={ok}")
print("total tests:", len(tests))
for name, body in tests:
    if "mock_client(" in body or "voluntary_switches()" in body:
        print(f"heavy {name}: serial={'let _serial = serial();' in body}")
