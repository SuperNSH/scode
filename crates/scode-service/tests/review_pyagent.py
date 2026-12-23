#!/usr/bin/python3
"""Review stand-in service speaking scode-ipc/v1 on fd 1 (read-only doc on fd 0)."""
import json
import os
import socket
import struct
import subprocess
import sys
import time

mode = sys.argv[1] if len(sys.argv) > 1 else "echo"
sock = socket.socket(fileno=1)


def read_exact(n):
    buf = b""
    while len(buf) < n:
        chunk = sock.recv(n - len(buf))
        if not chunk:
            return None
        buf += chunk
    return buf


def send_frame(header, payload=b"", fds=()):
    data = struct.pack("<II", len(header), len(payload)) + header + payload
    if fds:
        socket.send_fds(sock, [data], list(fds))
    else:
        sock.sendall(data)


def read_frame():
    prefix = read_exact(8)
    if prefix is None:
        return None
    header_len, payload_len = struct.unpack("<II", prefix)
    header = read_exact(header_len)
    payload = read_exact(payload_len)
    return json.loads(header.decode("utf-8")), payload


def reply(request, gen=None, result=None):
    header = json.dumps({
        "id": request.get("id", 0),
        "gen": request.get("gen", 0) if gen is None else gen,
        "ok": True,
        "result": {"mode": mode} if result is None else result,
    }).encode("utf-8")
    send_frame(header)


if mode == "setsid-grandchild":
    subprocess.Popen(["setsid", "sleep", "321"], close_fds=False)
    os._exit(0)

if mode == "zero-length-fd":
    fd = os.memfd_create("review-zero", os.MFD_CLOEXEC)
    socket.send_fds(sock, [], [fd])
    os.close(fd)

if mode == "gen-ahead":
    request, _ = read_frame()
    reply(request, gen=request.get("gen", 0) + 5)
    while read_frame() is not None:
        pass
    os._exit(0)

if mode == "unknown-id-then-answer":
    request, _ = read_frame()
    send_frame(json.dumps({"id": 999, "gen": 0, "ok": True, "result": {}}).encode("utf-8"))
    reply(request)
    while read_frame() is not None:
        pass
    os._exit(0)

if mode == "non-memfd-fd":
    request, _ = read_frame()
    path = os.path.join(os.environ.get("REVIEW_TMP", "."), "review-not-a-memfd")
    fd = os.open(path, os.O_RDWR | os.O_CREAT, 0o600)
    header = json.dumps({
        "id": request["id"], "gen": 0, "ok": True, "result": {},
        "pixels": {"shm": {"slot": 1, "len": 16}},
    }).encode("utf-8")
    send_frame(header, fds=[fd])
    while read_frame() is not None:
        pass
    os._exit(0)

if mode == "late-reply":
    request, _ = read_frame()
    time.sleep(0.6)
    reply(request)
    while read_frame() is not None:
        pass
    os._exit(0)

if mode == "crash-after":
    request, _ = read_frame()
    time.sleep(0.15)
    os._exit(3)

if mode == "exit-on-request":
    read_frame()
    os._exit(3)

if mode == "crash":
    os._exit(3)

while True:
    frame = read_frame()
    if frame is None:
        break
    request, _ = frame
    reply(request)
os._exit(0)
