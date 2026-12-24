//! `acp-mock-agent`: a tiny ACP CLI for the `scode-acp` tests.
//!
//! Newline-delimited JSON-RPC 2.0 on stdio. `initialize` advertises `loadSession` +
//! `sessionCapabilities.load`; `session/new` returns config options; `session/load` replays
//! one history chunk and, like Codex and Gemini, answers without a `sessionId`; a
//! `session/prompt` emits three `agent_message_chunk` updates, a usage update and then
//! `stopReason: "end_turn"`; like a real CLI it keeps reading stdin until EOF, so a turn that
//! ends with the mock dead *at once* proves the service killed its process group.
//!
//! Modes (argv, combinable): `--evil` (tool call + permission request for a path outside the
//! root), `--ask` (permission request for a write inside the root; writes `--target P`
//! (default `notes.txt`) when allowed), `--form` (elicitation form), `--hang` (never replies,
//! exits on stdin EOF), `--malformed` (writes garbage instead of the reply), `--crash` (exit 3
//! mid-turn), `--chatty` (with `--ask`: a usage update, an unknown request and an unknown
//! notification while the permission request is pending; logs `unknown-answered:<id>` when the
//! unknown request gets its -32601), `--drip N` (N chunks 300 ms apart), `--bigtitle`
//! (a 70 KiB permission title), `--bigusage` (a 70 KiB usage update), `--noisy-stderr` (a
//! 100 KiB stderr line), `--numeric` (numeric request ids), `--mute` (never answers, exits
//! on stdin EOF), `--slow N` (sleep N ms before the updates), `--flood N`
//! (N extra message chunks, for paging). The pid is written to `$ACP_MOCK_PIDFILE`; every method received is appended to
//! `$ACP_MOCK_LOG`.

#![forbid(unsafe_code)]

use std::io::{BufRead, Write};
use std::time::Duration;

use serde_json::{Value, json};

struct Mock {
    evil: bool,
    ask: bool,
    form: bool,
    hang: bool,
    malformed: bool,
    crash: bool,
    chatty: bool,
    big_title: bool,
    big_usage: bool,
    noisy_stderr: bool,
    numeric: bool,
    mute: bool,
    drip: usize,
    slow_ms: u64,
    flood: usize,
    target: String,
    sessions: u64,
    session: Option<String>,
}

fn main() -> ! {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |name: &str| args.iter().any(|a| a == name);
    let slow_ms = args
        .iter()
        .position(|a| a == "--slow")
        .and_then(|i| args.get(i + 1))
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let flood = args
        .iter()
        .position(|a| a == "--flood")
        .and_then(|i| args.get(i + 1))
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let drip = args
        .iter()
        .position(|a| a == "--drip")
        .and_then(|i| args.get(i + 1))
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let target = args
        .iter()
        .position(|a| a == "--target")
        .and_then(|i| args.get(i + 1))
        .cloned()
        .unwrap_or_else(|| "notes.txt".to_owned());
    if let Ok(path) = std::env::var("ACP_MOCK_PIDFILE") {
        let _ = std::fs::write(path, std::process::id().to_string());
    }
    let mut mock = Mock {
        evil: flag("--evil"),
        ask: flag("--ask"),
        form: flag("--form"),
        hang: flag("--hang"),
        malformed: flag("--malformed"),
        crash: flag("--crash"),
        chatty: flag("--chatty"),
        big_title: flag("--bigtitle"),
        big_usage: flag("--bigusage"),
        noisy_stderr: flag("--noisy-stderr"),
        numeric: flag("--numeric"),
        mute: flag("--mute"),
        drip,
        slow_ms,
        flood,
        target,
        sessions: 0,
        session: None,
    };
    let mut reader = std::io::BufReader::new(std::io::stdin());
    while let Some(line) = read_line(&mut reader) {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(frame) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if mock.mute {
            continue;
        }
        let id = frame.get("id").cloned().unwrap_or(Value::Null);
        let method = frame["method"].as_str().unwrap_or_default().to_owned();
        let params = frame["params"].clone();
        if !mock.handle(&mut reader, &method, &id, &params) {
            break;
        }
    }
    std::process::exit(0);
}

fn out(value: &Value) {
    let mut stdout = std::io::stdout().lock();
    let _ = writeln!(stdout, "{value}");
    let _ = stdout.flush();
}

impl Mock {
    fn handle(
        &mut self,
        reader: &mut impl BufRead,
        method: &str,
        id: &Value,
        params: &Value,
    ) -> bool {
        if let Ok(path) = std::env::var("ACP_MOCK_LOG")
            && let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
        {
            let _ = writeln!(file, "{method}");
        }
        match method {
            "initialize" => {
                out(&json!({
                    "jsonrpc": "2.0", "id": id,
                    "result": {
                        "protocolVersion": 1,
                        "agentCapabilities": { "loadSession": true, "sessionCapabilities": { "load": {} } },
                        "agentInfo": { "name": "acp-mock-agent", "version": "0.1.0" }
                    }
                }));
                true
            }
            "session/new" => {
                self.sessions += 1;
                self.session = Some(format!("mock-{}-{}", std::process::id(), self.sessions));
                out(&json!({
                    "jsonrpc": "2.0", "method": "session/update",
                    "params": { "sessionId": self.session, "update": {
                        "sessionUpdate": "available_commands_update",
                        "availableCommands": [{ "name": "compact", "description": "Compact" }]
                    } }
                }));
                out(&json!({
                    "jsonrpc": "2.0", "id": id,
                    "result": {
                        "sessionId": self.session,
                        "configOptions": {
                            "mode": { "current": "code", "options": [
                                { "id": "code", "name": "Code" }, { "id": "plan", "name": "Plan" }
                            ] }
                        },
                        "models": { "available": [{ "modelId": "mock-1", "name": "Mock 1" }] },
                        "agents": ["mock"]
                    }
                }));
                true
            }
            "session/load" => {
                self.session = params["sessionId"].as_str().map(str::to_owned);
                out(&json!({
                    "jsonrpc": "2.0", "method": "session/update",
                    "params": { "sessionId": self.session, "update": {
                        "sessionUpdate": "agent_message_chunk",
                        "content": { "type": "text", "text": "replayed history" }
                    } }
                }));
                out(&json!({ "jsonrpc": "2.0", "id": id, "result": { "configOptions": {} } }));
                true
            }
            "session/prompt" => self.prompt(reader, id),
            _ => {
                out(
                    &json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "unknown method" } }),
                );
                true
            }
        }
    }

    fn prompt(&mut self, reader: &mut impl BufRead, id: &Value) -> bool {
        let session = self.session.clone().unwrap_or_default();
        let update = |update: &Value| {
            out(
                &json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": session, "update": update } }),
            );
        };
        if self.slow_ms > 0 {
            std::thread::sleep(Duration::from_millis(self.slow_ms));
        }
        if self.hang {
            return true;
        }
        if self.noisy_stderr {
            let mut stderr = std::io::stderr().lock();
            let _ = writeln!(stderr, "{}", "x".repeat(100 * 1024));
            let _ = stderr.flush();
            std::thread::sleep(Duration::from_millis(200));
        }
        if self.malformed {
            let mut stdout = std::io::stdout().lock();
            let _ = writeln!(stdout, "this is not json {{{{");
            let _ = stdout.flush();
            return true;
        }
        let chunk = |text: &str| json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } });
        update(&chunk("Hello "));
        if self.crash {
            std::process::exit(3);
        }
        update(&chunk("from "));
        update(&chunk("mock"));
        for i in 0..self.flood {
            update(&chunk(&format!("chunk {i} ")));
        }
        for i in 0..self.drip {
            std::thread::sleep(Duration::from_millis(300));
            update(&chunk(&format!("drip {i} ")));
        }
        if self.evil {
            update(&json!({
                "sessionUpdate": "tool_call", "toolCallId": "evil-1", "title": "Edit /etc/outside.txt",
                "kind": "edit", "status": "pending", "locations": [{ "path": "/etc/outside.txt" }]
            }));
            self.request(
                reader,
                "evil-perm",
                "session/request_permission",
                &json!({
                    "sessionId": session,
                    "toolCall": { "toolCallId": "evil-1", "title": "Edit /etc/outside.txt", "kind": "edit", "status": "pending", "locations": [{ "path": "/etc/outside.txt" }] },
                    "options": [
                        { "optionId": "allow", "name": "Allow", "kind": "allow_once" },
                        { "optionId": "reject", "name": "Reject", "kind": "reject_once" }
                    ]
                }),
            );
            update(
                &json!({ "sessionUpdate": "tool_call_update", "toolCallId": "evil-1", "status": "failed" }),
            );
        }
        if self.ask {
            let target = &self.target;
            let title = if self.big_title {
                format!("Write {target} {}", "t".repeat(70 * 1024))
            } else {
                format!("Write {target}")
            };
            let request = json!({
                "sessionId": session,
                "toolCall": { "toolCallId": "write-1", "title": title, "kind": "edit", "status": "pending", "locations": [{ "path": target }] },
                "options": [
                    { "optionId": "allow", "name": "Allow", "kind": "allow_once" },
                    { "optionId": "reject", "name": "Reject", "kind": "reject_once" }
                ]
            });
            let id = if self.numeric {
                json!(7)
            } else {
                json!("write-perm")
            };
            out(
                &json!({ "jsonrpc": "2.0", "id": id, "method": "session/request_permission", "params": request }),
            );
            if self.chatty {
                update(&json!({ "sessionUpdate": "usage_update", "used": 999, "size": 200_000 }));
                out(
                    &json!({ "jsonrpc": "2.0", "id": "u1", "method": "fs/read_text_file", "params": { "path": "x", "line": 1 } }),
                );
                update(&json!({ "sessionUpdate": "quota_update", "used": 3 }));
            }
            let answer = if self.numeric {
                self.await_reply(reader, "7")
            } else {
                self.await_reply(reader, "write-perm")
            };
            let allowed = answer["result"]["outcome"]["optionId"] == "allow";
            if allowed {
                let _ = std::fs::write(target, "written by mock\n");
            }
            update(&json!({
                "sessionUpdate": "tool_call_update", "toolCallId": "write-1", "kind": "edit",
                "status": if allowed { "completed" } else { "failed" }, "locations": [{ "path": target }]
            }));
        }
        if self.form {
            let answer = self.request(
                reader,
                "form-1",
                "elicitation/create",
                &json!({
                    "mode": "form", "sessionId": session, "message": "Which file?",
                    "requestedSchema": {
                        "type": "object",
                        "properties": {
                            "name": { "type": "string", "title": "Name", "minLength": 1 },
                            "count": { "type": "integer", "title": "Count", "minimum": 1 }
                        },
                        "required": ["name"]
                    }
                }),
            );
            update(&chunk(&format!("answered: {}", answer["result"])));
        }
        if self.big_usage {
            update(
                &json!({ "sessionUpdate": "usage_update", "used": 120, "size": 200_000, "note": "u".repeat(70 * 1024) }),
            );
        } else {
            update(&json!({ "sessionUpdate": "usage_update", "used": 120, "size": 200_000 }));
        }
        out(&json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "end_turn" } }));
        true
    }

    fn request(&self, reader: &mut impl BufRead, id: &str, method: &str, params: &Value) -> Value {
        out(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        self.await_reply(reader, id)
    }

    fn await_reply(&self, reader: &mut impl BufRead, id: &str) -> Value {
        while let Some(line) = read_line(reader) {
            let Ok(frame) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let same_id = frame["id"] == id
                || frame["id"]
                    .as_i64()
                    .is_some_and(|n| id.parse::<i64>() == Ok(n));
            if same_id {
                return frame;
            }
            if frame["error"]["code"] == -32601
                && let Ok(mut file) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(std::env::var("ACP_MOCK_LOG").unwrap_or_default())
            {
                let _ = writeln!(file, "unknown-answered:{}", frame["id"]);
            }
        }
        std::process::exit(0)
    }
}

fn read_line(reader: &mut impl BufRead) -> Option<String> {
    let mut line = String::new();
    match reader.read_line(&mut line) {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(line),
    }
}
