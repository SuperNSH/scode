#!/usr/bin/python3
"""Review ACP agent: newline-delimited JSON-RPC 2.0 on stdio, hostile-but-valid shapes."""
import json
import sys

mode = sys.argv[1] if len(sys.argv) > 1 else "bigplan"


def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()


def reply(rid, result):
    send({"jsonrpc": "2.0", "id": rid, "result": result})


def update(obj):
    send({"jsonrpc": "2.0", "method": "session/update", "params": obj})


for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    request = json.loads(line)
    method = request.get("method")
    rid = request.get("id")
    if method == "initialize":
        reply(rid, {"protocolVersion": 1, "agentCapabilities": {}, "agentInfo": {"name": "review", "version": "0"}})
    elif method in ("session/new", "session/load"):
        reply(rid, {"sessionId": "review-session"})
    elif method == "session/prompt":
        if mode == "bigplan":
            update({"sessionUpdate": "plan_update", "entries": [{"content": "p" * 60 * 1024}]})
            update({"sessionUpdate": "tool_call", "toolCallId": "t1", "title": "reading sk-abcdefghijkl token", "status": "pending"})
            update({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "m" * 60 * 1024}})
            update({"sessionUpdate": "plan_update", "entries": [{"content": "small"}]})
        if mode == "bigtext":
            update({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "t" * 60 * 1024}})
            update({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "tail"}})
        reply(rid, {"stopReason": "end_turn"})
    else:
        send({"jsonrpc": "2.0", "id": rid, "error": {"code": -32601, "message": "unknown method"}})
