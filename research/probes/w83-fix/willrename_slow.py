import json
import os
import sys
import time

inp = sys.stdin.buffer
out = sys.stdout.buffer


def send(obj):
    body = json.dumps(obj).encode()
    out.write(b"Content-Length: " + str(len(body)).encode() + b"\r\n\r\n" + body)
    out.flush()


record = os.environ.get("FAKE_RECORD")
delay_ms = int(os.environ.get("FAKE_WILLRENAME_MS", "1500"))
while True:
    headers = {}
    line = inp.readline()
    if not line:
        break
    while line not in (b"\r\n", b"\n", b""):
        if b":" in line:
            k, v = line.decode(errors="ignore").split(":", 1)
            headers[k.strip().lower()] = v.strip()
        line = inp.readline()
        if not line:
            break
    n = int(headers.get("content-length", "0"))
    if n <= 0:
        continue
    raw = inp.read(n)
    try:
        msg = json.loads(raw)
    except Exception:
        continue
    method = msg.get("method", "")
    mid = msg.get("id")
    if record:
        with open(record, "a") as fh:
            fh.write(method + "\n")
    if method == "exit":
        break
    if mid is None:
        continue
    if method == "initialize":
        result = {
            "capabilities": {
                "textDocumentSync": 1,
                "workspace": {"fileOperations": {"willRename": True}},
            },
            "serverInfo": {"name": "willrename-slow", "version": "0"},
        }
    elif method == "workspace/willRenameFiles":
        time.sleep(delay_ms / 1000.0)
        result = None
        if os.environ.get("FAKE_WILLRENAME_PLAN") == "1":
            # a pre-rename workspace edit on the sibling of the renamed file: the
            # document that names it (main.rs: `mod lib;` -> `mod lib2;`)
            old_uri = (msg.get("params") or {}).get("files", [{}])[0].get("oldUri", "")
            base = old_uri.rsplit("/", 1)[-1]
            directory = old_uri[: -len(base)] if base else old_uri
            sibling = directory + ("main.rs" if base == "lib.rs" else "other.rs")
            result = {
                "changes": {
                    sibling: [
                        {
                            "range": {
                                "start": {"line": 0, "character": 4},
                                "end": {"line": 0, "character": 7},
                            },
                            "newText": "lib2",
                        }
                    ]
                }
            }
    else:
        result = None
    send({"jsonrpc": "2.0", "id": mid, "result": result})
