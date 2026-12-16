import sys, json, os
inp = sys.stdin.buffer
out = sys.stdout.buffer
def send(obj):
    body = json.dumps(obj).encode()
    out.write(b"Content-Length: " + str(len(body)).encode() + b"\r\n\r\n" + body)
    out.flush()
mode = os.environ.get("FAKE_PREPARE", "false")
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
    record = os.environ.get("FAKE_RECORD")
    if record:
        with open(record, "a") as fh:
            fh.write(method + "\n")
    if method == "exit":
        break
    if mid is None:
        continue
    if method == "initialize":
        result = {"capabilities": {"renameProvider": {"prepareProvider": True}, "textDocumentSync": 1, "completionProvider": True, "hoverProvider": True}, "serverInfo": {"name": "fake", "version": "0"}}
    elif method == "textDocument/prepareRename":
        if mode == "false":
            result = False
        elif mode == "true":
            result = True
        elif mode == "objfalse":
            result = {"defaultBehavior": False}
        elif mode == "objtrue":
            result = {"defaultBehavior": True}
        elif mode == "range":
            result = {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 5}}
        else:
            result = None
    elif method == "shutdown":
        result = None
    else:
        result = None
    send({"jsonrpc": "2.0", "id": mid, "result": result})
