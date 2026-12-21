import json
import os
import sys

inp = sys.stdin.buffer
out = sys.stdout.buffer


def send(obj):
    body = json.dumps(obj).encode()
    out.write(b"Content-Length: " + str(len(body)).encode() + b"\r\n\r\n" + body)
    out.flush()


record = os.environ.get("FAKE_RECORD")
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
        uri = ""
        doc = (msg.get("params") or {}).get("textDocument") or {}
        if method in ("textDocument/didOpen", "textDocument/didChange", "textDocument/didClose"):
            uri = "\t" + str(doc.get("uri", ""))
        with open(record, "a") as fh:
            fh.write(method + uri + "\n")
    if method == "exit":
        break
    if mid is None:
        continue
    if method == "initialize":
        result = {
            "capabilities": {
                "textDocumentSync": 1,
                "workspace": {"fileOperations": {"willRename": True, "didRename": True}},
            },
            "serverInfo": {"name": "w86-record", "version": "0"},
        }
    else:
        result = None
    send({"jsonrpc": "2.0", "id": mid, "result": result})
