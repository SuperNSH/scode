//! Audit v3 fix pass (`research/notes/audit-v3-fix-acp.md`): red-first tests of H8 (the
//! workspace permission boundary), H4 + M18 (`session/load`), H6 (streaming and cancel), H7
//! (traffic while a permission request is open), the acp side of H3, M17, M19, M20 and the acp
//! LOWs.

mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::*;
use scode_acp::turn::{Interrupt, Progress, TurnDriver, TurnError};
use scode_acp::wire::{Id, Incoming, SessionUpdate};
use scode_proto::ErrorCode;
use scode_service::ipc::Op;
use scode_service::supervisor::{ServiceHandle, ServiceState, Supervisor};
use serde_json::{Value, json};

struct Agents {
    tag: Tag,
    name: &'static str,
}

impl Drop for Agents {
    fn drop(&mut self) {
        let survived = wait_until(Duration::from_secs(3), || self.tag.alive().is_empty());
        let left = kill_survivors(&self.tag);
        if std::thread::panicking() || survived {
            return;
        }
        panic!("{}: mock agents were still alive: {:?}", self.name, left);
    }
}

fn agents(dir: &tempfile::TempDir, name: &'static str) -> Agents {
    Agents {
        tag: tag(dir),
        name,
    }
}

/// A scratch workspace with a canonical root and a second directory outside it.
struct Workspace {
    dir: tempfile::TempDir,
    outside: tempfile::TempDir,
    root: PathBuf,
}

impl Workspace {
    fn new(tag: &str) -> Self {
        let dir = scratch(tag);
        let outside = tempfile::Builder::new()
            .prefix("scode-acp-outside-")
            .tempdir_in(std::env::temp_dir())
            .expect("outside dir");
        let root = root(&dir).canonicalize().expect("canonical root");
        Self { dir, outside, root }
    }

    fn outside(&self) -> PathBuf {
        self.outside
            .path()
            .canonicalize()
            .expect("canonical outside")
    }
}

/// Follows a turn from the reply of `prompt` / `permission` / `answer` until it is not
/// `running` any more and returns that reply, its `events` replaced by every event seen.
fn settled_from(supervisor: &Supervisor, handle: &ServiceHandle, reply: Value) -> Value {
    let mut reply = reply;
    let mut events: Vec<Value> = reply["events"].as_array().cloned().unwrap_or_default();
    let started = Instant::now();
    while reply["status"] == "running" {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the turn did not settle: {reply}"
        );
        reply = ok(&req(
            supervisor,
            handle,
            custom("events"),
            json!({ "cursor": next_cursor(&events) }),
        )
        .unwrap());
        events.extend(reply["events"].as_array().cloned().unwrap_or_default());
    }
    if let Some(list) = reply["events"].as_array_mut() {
        *list = events;
    }
    reply
}

/// `(code, message)` of the `error` field of an `error` reply.
fn error_of(reply: &Value) -> (ErrorCode, String) {
    assert_eq!(reply["status"], "error", "{reply}");
    let code = serde_json::from_value(reply["error"]["code"].clone()).expect("error code");
    (
        code,
        reply["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
    )
}

fn next_cursor(events: &[Value]) -> u64 {
    events
        .last()
        .and_then(|e| e["seq"].as_u64())
        .map_or(0, |seq| seq + 1)
}

// ---------------------------------------------------------------------------------------------
// H8 — the workspace permission boundary
// ---------------------------------------------------------------------------------------------

fn prompting(root: &Path, auto_approve: bool) -> TurnDriver {
    let mut driver = TurnDriver::new(root, None, auto_approve, "hi");
    driver.start();
    driver
        .on_frame(Incoming::Reply(
            Id::Number(1),
            Ok(json!({ "protocolVersion": 1 })),
        ))
        .unwrap();
    driver
        .on_frame(Incoming::Reply(
            Id::Number(2),
            Ok(json!({ "sessionId": "s" })),
        ))
        .unwrap();
    driver.take_out();
    driver.take_events();
    driver
}

fn permission(id: &str, tool_call: Value) -> Incoming {
    Incoming::parse(
        &json!({
            "jsonrpc": "2.0", "id": id, "method": "session/request_permission",
            "params": {
                "sessionId": "s",
                "toolCall": tool_call,
                "options": [
                    { "optionId": "allow", "name": "Allow", "kind": "allow_once" },
                    { "optionId": "reject", "name": "Reject", "kind": "reject_once" }
                ]
            }
        })
        .to_string(),
    )
    .unwrap()
}

fn call(kind: Value, paths: &[&str], raw_input: Option<Value>) -> Value {
    let mut tool_call =
        json!({ "toolCallId": "t1", "title": "tool", "kind": kind, "status": "pending" });
    tool_call["locations"] = json!(
        paths
            .iter()
            .map(|p| json!({ "path": p }))
            .collect::<Vec<_>>()
    );
    if let Some(raw_input) = raw_input {
        tool_call["rawInput"] = raw_input;
    }
    tool_call
}

/// What the screen did with a permission request: the progress, the reply line written to the
/// agent and the decision of the `permission` event.
fn screened(driver: &mut TurnDriver, frame: Incoming) -> (Progress, String, Value) {
    let progress = driver.on_frame(frame).unwrap();
    let out = driver.take_out();
    let line = out.first().cloned().unwrap_or_default();
    let decision = driver
        .take_events()
        .iter()
        .find(|e| e.kind == "permission")
        .map(|e| e.data["decision"].clone())
        .unwrap_or(Value::Null);
    (progress, line, decision)
}

fn is_ask(progress: &Progress) -> bool {
    matches!(
        progress,
        Progress::Interrupted(interrupt) if matches!(**interrupt, Interrupt::Permission { .. })
    )
}

#[test]
fn h8_1_a_read_without_a_target_asks_instead_of_being_allowed() {
    let ws = Workspace::new("h8-notarget");
    for kind in ["read", "search", "think"] {
        let mut driver = prompting(&ws.root, true);
        let (progress, line, decision) = screened(
            &mut driver,
            permission(
                "r1",
                json!({ "toolCallId": "g", "kind": kind, "title": "Read /etc/shadow", "locations": [] }),
            ),
        );
        assert!(
            is_ask(&progress),
            "{kind} with no target was auto-allowed ({decision}): {line}"
        );
        assert_eq!(decision, json!("ask"), "{kind}");
    }
    let mut driver = prompting(&ws.root, true);
    let (progress, line, _) = screened(
        &mut driver,
        permission(
            "r2",
            json!({ "toolCallId": "g", "kind": "read", "title": "Read", "locations": [{ "path": "" }] }),
        ),
    );
    assert!(is_ask(&progress), "an empty path is no target: {line}");
}

#[test]
fn h8_2_a_targetless_edit_is_not_auto_approved() {
    let ws = Workspace::new("h8-autoedit");
    let mut driver = prompting(&ws.root, true);
    let (progress, line, decision) = screened(
        &mut driver,
        permission(
            "e1",
            json!({ "toolCallId": "e", "kind": "edit", "title": "Edit", "locations": [] }),
        ),
    );
    assert!(
        is_ask(&progress),
        "an edit with empty locations was auto-approved under autoApprove ({decision}): {line}"
    );
    let mut driver = prompting(&ws.root, true);
    let (progress, line, _) = screened(
        &mut driver,
        Incoming::parse(
            &json!({
                "jsonrpc": "2.0", "id": "b1", "method": "session/request_permission",
                "params": { "toolName": "bash", "options": [{ "optionId": "allow", "kind": "allow_once" }] }
            })
            .to_string(),
        )
        .unwrap(),
    );
    assert!(
        is_ask(&progress),
        "a targetless bash call was auto-approved: {line}"
    );
    let mut driver = prompting(&ws.root, true);
    let (progress, line, _) = screened(
        &mut driver,
        permission(
            "b2",
            json!({ "toolCallId": "b", "kind": "execute", "title": "Run", "locations": [] }),
        ),
    );
    assert!(
        is_ask(&progress),
        "a targetless execute was auto-approved: {line}"
    );
}

#[test]
fn h8_3_every_location_must_be_inside_the_workspace() {
    let ws = Workspace::new("h8-multi");
    std::fs::write(ws.root.join("README.md"), "readme").unwrap();
    for (kind, auto) in [("read", true), ("edit", true), ("edit", false)] {
        let mut driver = prompting(&ws.root, auto);
        let (progress, line, decision) = screened(
            &mut driver,
            permission(
                "m1",
                call(json!(kind), &["README.md", "../outside.txt"], None),
            ),
        );
        assert_eq!(
            decision,
            json!("deny"),
            "{kind} (autoApprove {auto}) with [inside, outside] was allowed: {line}"
        );
        assert!(matches!(progress, Progress::Running));
        assert!(
            !line.contains("\"allow\""),
            "the outside location was never checked: {line}"
        );
    }
    let mut driver = prompting(&ws.root, true);
    let (_, _, decision) = screened(
        &mut driver,
        permission(
            "m2",
            call(json!("read"), &["README.md", "src/lib.rs"], None),
        ),
    );
    assert_eq!(decision, json!("allow"), "all locations inside is allowed");
}

#[test]
fn h8_4_a_symlink_to_outside_is_outside() {
    let ws = Workspace::new("h8-symlink");
    let outside = ws.outside();
    let secret = outside.join("secret.txt").to_string_lossy().into_owned();
    let secret: &str = &secret;
    std::fs::write(outside.join("secret.txt"), "secret").unwrap();
    std::fs::create_dir_all(outside.join("dir")).unwrap();
    std::os::unix::fs::symlink(outside.join("secret.txt"), ws.root.join("link.txt")).unwrap();
    std::os::unix::fs::symlink(outside.join("dir"), ws.root.join("dirlink")).unwrap();
    std::fs::write(ws.root.join("inside.txt"), "inside").unwrap();
    std::os::unix::fs::symlink("inside.txt", ws.root.join("rel.txt")).unwrap();

    for (kind, path, auto) in [
        ("read", "link.txt", false),
        ("read", "link.txt", true),
        ("edit", "link.txt", true),
        ("edit", "dirlink/new.txt", true),
        ("read", "dirlink", true),
        ("read", secret, true),
    ] {
        let mut driver = prompting(&ws.root, auto);
        let (progress, line, decision) = screened(
            &mut driver,
            permission("s1", call(json!(kind), &[path], None)),
        );
        assert_eq!(
            decision,
            json!("deny"),
            "{kind} of {path} (autoApprove {auto}) through a symlink left the workspace: {line}"
        );
        assert!(matches!(progress, Progress::Running));
    }
    for (kind, path) in [
        ("read", "rel.txt"),
        ("edit", "notes.txt"),
        ("read", "inside.txt"),
    ] {
        let mut driver = prompting(&ws.root, true);
        let (progress, line, decision) = screened(
            &mut driver,
            permission("s2", call(json!(kind), &[path], None)),
        );
        assert_eq!(
            decision,
            json!("allow"),
            "{kind} of {path} stays inside the workspace: {line}"
        );
        assert!(matches!(progress, Progress::Running));
    }
    std::fs::create_dir_all(ws.root.join("dir")).unwrap();
    std::os::unix::fs::symlink(ws.root.join("dir"), ws.root.join("inlink")).unwrap();
    let mut driver = prompting(&ws.root, true);
    let (_, _, decision) = screened(
        &mut driver,
        permission("s3", call(json!("edit"), &["inlink/../inside.txt"], None)),
    );
    assert_eq!(
        decision,
        json!("allow"),
        "`..` after a symlink to a directory inside the root stays inside"
    );
    let mut driver = prompting(&ws.root, true);
    let (_, _, decision) = screened(
        &mut driver,
        permission("s5", call(json!("edit"), &["dirlink/../inside.txt"], None)),
    );
    assert_eq!(
        decision,
        json!("deny"),
        "`..` after a symlink to an outside directory is resolved the way the kernel does"
    );
    std::os::unix::fs::symlink(ws.root.join("loop_a"), ws.root.join("loop_b")).unwrap();
    std::os::unix::fs::symlink(ws.root.join("loop_b"), ws.root.join("loop_a")).unwrap();
    std::os::unix::fs::symlink(outside.join("missing.txt"), ws.root.join("gone.txt")).unwrap();
    for path in ["loop_a", "gone.txt"] {
        let mut driver = prompting(&ws.root, true);
        let (_, line, decision) = screened(
            &mut driver,
            permission("s4", call(json!("edit"), &[path], None)),
        );
        assert_eq!(decision, json!("deny"), "unresolvable {path}: {line}");
    }
}

#[test]
fn h8_5_a_raw_input_command_is_never_auto_approved() {
    let ws = Workspace::new("h8-command");
    for (kind, raw) in [
        (
            json!("edit"),
            json!({ "path": "notes.txt", "command": "rm -rf ../x" }),
        ),
        (
            json!("edit"),
            json!({ "rawParams": { "cmd": ["sh", "-c", "cat /etc/shadow"] } }),
        ),
        (json!(null), json!({ "Command": "ls" })),
        (json!("execute"), json!({ "command": "make" })),
        (json!("execute"), json!(null)),
    ] {
        let mut driver = prompting(&ws.root, true);
        let (progress, line, decision) = screened(
            &mut driver,
            permission("c1", call(kind.clone(), &["."], Some(raw.clone()))),
        );
        assert!(
            is_ask(&progress),
            "{kind} with rawInput {raw} was auto-approved under autoApprove ({decision}): {line}"
        );
    }
    let mut driver = prompting(&ws.root, true);
    let (progress, line, decision) = screened(
        &mut driver,
        permission(
            "c2",
            call(
                json!("edit"),
                &["notes.txt"],
                Some(json!({ "path": "notes.txt", "oldText": "a", "newText": "b" })),
            ),
        ),
    );
    assert!(
        matches!(progress, Progress::Running) && decision == json!("allow"),
        "an edit without a command is auto-approved: {line}"
    );
}

#[test]
fn h8_service_asks_before_editing_through_a_symlink_even_under_auto_approve() {
    let ws = Workspace::new("h8-link-service");
    let _guard = agents(&ws.dir, "h8-link-service");
    let outside = ws.outside();
    std::fs::write(outside.join("secret.txt"), "secret\n").unwrap();
    std::os::unix::fs::symlink(outside.join("secret.txt"), ws.root.join("link.txt")).unwrap();
    let supervisor = Supervisor::new(config(&ws.dir));
    let handle = spawn(&supervisor).unwrap();
    let opened = req(
        &supervisor,
        &handle,
        Op::Open,
        open_params_trusted(&ws.dir, &["--ask", "--target", "link.txt"], true, true),
    )
    .unwrap();
    ok(&opened);
    let reply = settled_from(
        &supervisor,
        &handle,
        ok(&req(
            &supervisor,
            &handle,
            custom("prompt"),
            json!({ "text": "write it" }),
        )
        .unwrap()),
    );
    assert_eq!(
        reply["status"],
        "done",
        "a write through a symlink to {} was auto-approved: {reply}",
        outside.display()
    );
    assert!(
        reply["request"].is_null(),
        "the host was asked about a target outside"
    );
    let decisions: Vec<Value> = reply["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "permission")
        .map(|e| e["data"]["decision"].clone())
        .collect();
    assert_eq!(decisions, vec![json!("deny")], "{reply}");
    assert_eq!(
        std::fs::read_to_string(outside.join("secret.txt")).unwrap(),
        "secret\n",
        "the outside file was not written"
    );
}

// ---------------------------------------------------------------------------------------------
// H4 + M18 — session/load without a session id, history replayed while loading
// ---------------------------------------------------------------------------------------------

#[test]
fn h4_m18_the_second_turn_resumes_when_the_agent_omits_the_session_id_and_replays_no_history() {
    let dir = scratch("h4-load");
    let _guard = agents(&dir, "h4-load");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor).unwrap();
    open(&supervisor, &handle, &dir, &[]);
    let first = settled_from(
        &supervisor,
        &handle,
        ok(&req(
            &supervisor,
            &handle,
            custom("prompt"),
            json!({ "text": "one" }),
        )
        .unwrap()),
    );
    assert_eq!(first["status"], "done", "{first}");
    let second = settled_from(
        &supervisor,
        &handle,
        ok(&req(
            &supervisor,
            &handle,
            custom("prompt"),
            json!({ "text": "two" }),
        )
        .unwrap()),
    );
    assert_eq!(
        second["status"], "done",
        "the second turn must resume the session the agent loaded: {second}"
    );
    assert_eq!(
        mock_log(&dir),
        vec![
            "initialize",
            "session/new",
            "session/prompt",
            "initialize",
            "session/load",
            "session/prompt"
        ]
    );
    let texts: Vec<&str> = second["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "agent_message")
        .map(|e| e["text"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(
        texts,
        vec!["Hello ", "from ", "mock"],
        "history replayed during session/load was emitted as new"
    );
}

fn resuming(root: &Path) -> TurnDriver {
    let mut driver = TurnDriver::new(root, Some("old-session".into()), false, "hi");
    driver.start();
    driver.take_out();
    driver.take_out();
    driver
        .on_frame(Incoming::Reply(
            Id::Number(1),
            Ok(json!({ "protocolVersion": 1, "agentCapabilities": { "loadSession": true } })),
        ))
        .unwrap();
    assert!(
        driver.take_out()[0].contains("session/load"),
        "the previous session is resumed when advertised"
    );
    driver
}

#[test]
fn h4_a_load_result_without_a_session_id_keeps_the_requested_id() {
    let mut driver = resuming(Path::new("/ws/proj"));
    let progress = driver
        .on_frame(Incoming::Reply(Id::Number(2), Ok(json!({}))))
        .expect("Codex and Gemini answer session/load without a sessionId");
    assert_eq!(progress, Progress::Running);
    assert_eq!(driver.session_id(), Some("old-session"));
    assert!(driver.take_out()[0].contains("\"sessionId\":\"old-session\""));

    let mut driver = resuming(Path::new("/ws/proj"));
    driver
        .on_frame(Incoming::Reply(
            Id::Number(2),
            Ok(json!({ "sessionId": "", "configOptions": { "mode": {} }, "models": {} })),
        ))
        .unwrap();
    assert_eq!(
        driver.session_id(),
        Some("old-session"),
        "an empty id is no id"
    );
    assert!(driver.config_options().is_some());
    assert!(driver.models().is_some());

    let mut driver = resuming(Path::new("/ws/proj"));
    driver
        .on_frame(Incoming::Reply(
            Id::Number(2),
            Ok(json!({ "sessionId": "renamed" })),
        ))
        .unwrap();
    assert_eq!(
        driver.session_id(),
        Some("renamed"),
        "an id the agent returns wins"
    );
}

#[test]
fn h4_a_refused_or_malformed_load_falls_back_to_session_new_once() {
    let mut driver = resuming(Path::new("/ws/proj"));
    driver
        .on_frame(Incoming::Reply(
            Id::Number(2),
            Err(json!({ "code": -32000, "message": "unknown session" })),
        ))
        .unwrap();
    assert!(
        driver.take_out()[0].contains("session/new"),
        "retry without load"
    );
    driver
        .on_frame(Incoming::Reply(
            Id::Number(2),
            Ok(json!({ "sessionId": "fresh" })),
        ))
        .unwrap();
    assert!(driver.take_out()[0].contains("session/prompt"));
    assert_eq!(driver.session_id(), Some("fresh"));

    let mut driver = resuming(Path::new("/ws/proj"));
    driver
        .on_frame(Incoming::Reply(
            Id::Number(2),
            Ok(json!({ "sessionId": 5 })),
        ))
        .unwrap();
    assert!(
        driver.take_out()[0].contains("session/new"),
        "a load result of the wrong shape is retried as session/new"
    );
    driver
        .on_frame(Incoming::Reply(
            Id::Number(2),
            Err(json!({ "code": -32000, "message": "no" })),
        ))
        .unwrap_err();
}

#[test]
fn m18_updates_sent_while_the_session_opens_are_not_emitted() {
    let mut driver = resuming(Path::new("/ws/proj"));
    let chunk = Incoming::parse(
        &json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": "old-session", "update": { "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "replayed: what you asked last time" } } } })
            .to_string(),
    )
    .unwrap();
    assert_eq!(
        driver.on_frame(chunk).unwrap(),
        Progress::Running,
        "traffic while loading is not a violation"
    );
    assert!(
        driver.take_events().is_empty(),
        "history replayed by session/load was emitted as new"
    );
    let mut driver = TurnDriver::new(Path::new("/ws/proj"), None, false, "hi");
    driver.start();
    driver
        .on_frame(Incoming::Reply(
            Id::Number(1),
            Ok(json!({ "protocolVersion": 1 })),
        ))
        .unwrap();
    driver
        .on_frame(Incoming::parse(
            &json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "update": { "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "early" } } } })
                .to_string(),
        )
        .unwrap())
        .unwrap();
    assert!(driver.take_events().is_empty(), "during session/new too");
}

#[test]
fn h4_the_fallback_reason_is_kept() {
    let mut driver = resuming(Path::new("/ws/proj"));
    assert_eq!(driver.load_fallback(), None);
    driver
        .on_frame(Incoming::Reply(
            Id::Number(2),
            Err(json!({ "code": -32000, "message": "unknown session" })),
        ))
        .unwrap();
    assert_eq!(
        driver.load_fallback(),
        Some("unknown session"),
        "the host can tell why the context was lost"
    );
}

// ---------------------------------------------------------------------------------------------
// H7 — normal agent traffic while a permission request is open
// ---------------------------------------------------------------------------------------------

fn asking(root: &Path) -> TurnDriver {
    let mut driver = prompting(root, false);
    let progress = driver
        .on_frame(permission("p1", call(json!("edit"), &["notes.txt"], None)))
        .unwrap();
    assert!(is_ask(&progress), "{progress:?}");
    driver.take_out();
    driver.take_events();
    driver
}

const USAGE: &str = r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"usage_update","used":7}}}"#;
const CHUNK: &str = r#"{"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"working"}}}}"#;

#[test]
fn h7_1_updates_while_a_permission_request_is_open_are_applied_not_fatal() {
    let ws = Workspace::new("h7-usage");
    let mut driver = asking(&ws.root);
    let progress = driver
        .on_frame(Incoming::parse(USAGE).unwrap())
        .expect("Codex keeps sending usage updates while it waits for the answer");
    assert_eq!(progress, Progress::Running);
    assert_eq!(driver.usage().unwrap()["used"], 7);
    assert!(
        driver.open_interrupt().is_some(),
        "the request stays open for the host"
    );
    assert_eq!(
        driver.on_frame(Incoming::parse(CHUNK).unwrap()).unwrap(),
        Progress::Running
    );
    assert!(
        driver
            .take_events()
            .iter()
            .any(|e| e.kind == "agent_message")
    );
    assert_eq!(
        driver.decide(&Id::Text("p1".into()), "allow").unwrap(),
        Progress::Running
    );
    assert!(matches!(
        driver.on_frame(Incoming::Reply(
            Id::Number(3),
            Ok(json!({ "stopReason": "end_turn" }))
        )),
        Ok(Progress::Finished(_))
    ));
    let mut driver = asking(&ws.root);
    assert!(
        matches!(
            driver.on_frame(Incoming::Reply(
                Id::Number(3),
                Ok(json!({ "stopReason": "end_turn" }))
            )),
            Err(TurnError::Parse(ref message)) if message == "agent ended the prompt with a request still open"
        ),
        "the prompt reply under an open request stays a violation"
    );
}

#[test]
fn h7_2_a_second_request_while_one_is_open_is_queued_not_fatal() {
    let ws = Workspace::new("h7-queue");
    let mut driver = asking(&ws.root);
    let second = permission("p2", call(json!("edit"), &["other.txt"], None));
    assert_eq!(
        driver.on_frame(second).unwrap(),
        Progress::Running,
        "queued behind the open one"
    );
    assert!(driver.take_out().is_empty(), "nothing is answered yet");
    let progress = driver.decide(&Id::Text("p1".into()), "allow").unwrap();
    assert!(
        matches!(progress, Progress::Interrupted(ref next) if matches!(**next, Interrupt::Permission { ref request_id, .. } if *request_id == Id::Text("p2".into()))),
        "the queued request opens next: {progress:?}"
    );
    assert_eq!(
        driver.open_interrupt().unwrap().request_id(),
        &Id::Text("p2".into())
    );
    let events = driver.take_events();
    assert_eq!(
        events
            .iter()
            .filter(|e| e.kind == "permission" && e.data["decision"] == "ask")
            .count(),
        1,
        "the queued request is announced when it opens"
    );
    let mut driver = asking(&ws.root);
    assert_eq!(
        driver
            .on_frame(permission(
                "p3",
                call(json!("edit"), &["../outside.txt"], None)
            ))
            .unwrap(),
        Progress::Running,
        "a request the screen decides is answered at once while another is open"
    );
    assert!(driver.take_out()[0].contains("reject"));
    assert!(driver.open_interrupt().is_some());
    assert_eq!(
        driver.on_frame(Incoming::parse(USAGE).unwrap()).unwrap(),
        Progress::Running
    );
    driver.cancel();
    assert!(driver.open_interrupt().is_none());
    assert!(
        driver
            .on_frame(permission("p9", call(json!("edit"), &["x"], None)))
            .is_err(),
        "nothing is queued after the turn ended"
    );
}

#[test]
fn h7_3_unknown_requests_are_answered_with_32601_and_unknown_notifications_ignored() {
    let ws = Workspace::new("h7-unknown");
    let mut driver = prompting(&ws.root, false);
    let unknown = Incoming::parse(
        r#"{"jsonrpc":"2.0","id":"u1","method":"fs/read_text_file","params":{"path":"x"}}"#,
    )
    .unwrap();
    assert!(
        format!("{unknown:?}").starts_with("UnknownRequest("),
        "an unknown request parses as such: {unknown:?}"
    );
    assert_eq!(driver.on_frame(unknown).unwrap(), Progress::Running);
    let out = driver.take_out();
    assert_eq!(out.len(), 1);
    assert!(
        out[0].contains("\"id\":\"u1\"") && out[0].contains("-32601"),
        "{}",
        out[0]
    );
    let note =
        Incoming::parse(r#"{"jsonrpc":"2.0","method":"session/steer","params":{}}"#).unwrap();
    assert!(
        format!("{note:?}").starts_with("UnknownNotification("),
        "an unknown notification parses as such: {note:?}"
    );
    assert_eq!(driver.on_frame(note).unwrap(), Progress::Running);
    assert!(driver.take_out().is_empty(), "nothing to answer");

    let mut driver = TurnDriver::new(&ws.root, None, false, "hi");
    driver.start();
    driver.take_out();
    assert_eq!(
        driver
            .on_frame(Incoming::parse(r#"{"jsonrpc":"2.0","id":5,"method":"x/y"}"#).unwrap())
            .unwrap(),
        Progress::Running,
        "during the handshake too"
    );
    assert!(driver.take_out()[0].contains("\"id\":5"));

    assert!(
        Incoming::parse("this is not json").is_err(),
        "a non-JSON line is still a violation"
    );
    assert!(
        Incoming::parse(r#"{"jsonrpc":"1.0","id":1,"method":"x"}"#).is_err(),
        "the envelope stays strict"
    );
    assert!(
        Incoming::parse(
            r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionUpdate":"agent_message_chunk","content":{"text":5}}}"#
        )
        .is_err(),
        "a malformed update is still a violation"
    );
}

#[test]
fn h7_service_a_usage_update_during_a_pending_permission_request_does_not_end_the_turn() {
    let dir = scratch("h7-chatty");
    let _guard = agents(&dir, "h7-chatty");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor).unwrap();
    open(&supervisor, &handle, &dir, &["--ask", "--chatty"]);
    let reply = settled_from(
        &supervisor,
        &handle,
        ok(&req(
            &supervisor,
            &handle,
            custom("prompt"),
            json!({ "text": "write it" }),
        )
        .unwrap()),
    );
    assert_eq!(
        reply["status"], "awaiting_permission",
        "traffic while the request was pending ended the turn: {reply}"
    );
    let resumed = ok(&req(
        &supervisor,
        &handle,
        custom("permission"),
        json!({ "turn": 1, "requestId": "write-perm", "optionId": "allow" }),
    )
    .unwrap());
    assert_ne!(resumed["status"], "error", "{resumed}");
    let done = settled_after(&supervisor, &handle, &json!("write-perm")).0;
    assert_eq!(done["status"], "done", "{done}");
    let (_, events) = turn_events(&supervisor, &handle);
    let usage: Vec<u64> = events
        .iter()
        .filter(|e| e["kind"] == "usage")
        .map(|e| e["data"]["used"].as_u64().unwrap_or(0))
        .collect();
    assert_eq!(
        usage,
        vec![999, 120],
        "the usage update sent while the request was pending is delivered"
    );
    assert!(
        mock_log(&dir)
            .iter()
            .any(|line| line.starts_with("unknown-answered")),
        "the unknown request was answered with -32601: {:?}",
        mock_log(&dir)
    );
    assert!(wait_until(Duration::from_secs(2), || root(&dir)
        .join("notes.txt")
        .exists()));
}

// ---------------------------------------------------------------------------------------------
// H6 — streaming and cancel: every op answers at once, `cancel` stops the running turn
// ---------------------------------------------------------------------------------------------

#[test]
fn h6_prompt_returns_at_once_and_events_stream_while_the_turn_runs() {
    let dir = scratch("h6-stream");
    let _guard = agents(&dir, "h6-stream");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor).unwrap();
    open(&supervisor, &handle, &dir, &["--drip", "6"]);
    let started = Instant::now();
    let reply = match req_timeout(
        &supervisor,
        &handle,
        custom("prompt"),
        json!({ "text": "go" }),
        Duration::from_secs(3),
    ) {
        Ok(delivered) => ok(&delivered),
        Err(error) => panic!("prompt must return at once with the turn id: {error}"),
    };
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(1_500),
        "prompt blocked for {elapsed:?}: {reply}"
    );
    assert_eq!(reply["status"], "running", "{reply}");
    assert_eq!(reply["turn"], 1);
    let (reply, _) = follow(&supervisor, &handle, Duration::from_secs(5), |r, ev| {
        r["status"] == "running" && ev.iter().filter(|e| e["kind"] == "agent_message").count() >= 4
    });
    assert_eq!(reply["status"], "running", "the turn is still running");
    assert!(
        mock_pid(&dir).is_some_and(proc_exists),
        "the agent is alive while its events stream"
    );
    let pid = mock_pid(&dir).unwrap();
    assert_eq!(handle.bump_gen(), 1, "cancel is a generation bump");
    assert!(
        wait_until(Duration::from_millis(2_500), || !proc_exists(pid)),
        "the agent was not interrupted"
    );
    let (reply, _) = follow(&supervisor, &handle, Duration::from_secs(2), |r, _| {
        r["status"] == "cancelled"
    });
    assert_eq!(reply["turn"], 1);
    assert!(
        matches!(handle.state(), ServiceState::Active),
        "the service stayed healthy: {:?}",
        handle.state()
    );
    let again = ok(&req(
        &supervisor,
        &handle,
        custom("prompt"),
        json!({ "text": "again" }),
    )
    .unwrap());
    assert_eq!(again["status"], "running");
    assert_eq!(again["turn"], 2);
    let (done, _) = settled(&supervisor, &handle);
    assert_eq!(done["status"], "done", "{done}");
}

#[test]
fn h6_a_hanging_agent_is_cancelled_without_a_request_deadline() {
    let dir = scratch("h6-hang");
    let _guard = agents(&dir, "h6-hang");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor).unwrap();
    open(&supervisor, &handle, &dir, &["--hang"]);
    let reply = match req_timeout(
        &supervisor,
        &handle,
        custom("prompt"),
        json!({ "text": "hang" }),
        Duration::from_secs(3),
    ) {
        Ok(delivered) => ok(&delivered),
        Err(error) => panic!("prompt must return at once, not block until the deadline: {error}"),
    };
    assert_eq!(reply["status"], "running", "{reply}");
    assert!(wait_until(Duration::from_secs(2), || mock_pid(&dir)
        .is_some_and(proc_exists)));
    let pid = mock_pid(&dir).unwrap();
    let st = ok(&req(&supervisor, &handle, Op::Status, json!({})).unwrap());
    assert_eq!(st["agentsAlive"], 1, "{st}");
    let (reply, _) = follow(&supervisor, &handle, Duration::from_secs(1), |r, _| {
        r["status"] == "running"
    });
    assert!(reply["request"].is_null(), "{reply}");
    assert_eq!(handle.bump_gen(), 1);
    assert!(
        wait_until(Duration::from_millis(2_500), || !proc_exists(pid)),
        "the hanging agent was not interrupted"
    );
    let (reply, _) = follow(&supervisor, &handle, Duration::from_secs(2), |r, _| {
        r["status"] == "cancelled"
    });
    assert_eq!(reply["status"], "cancelled");
    assert!(
        matches!(handle.state(), ServiceState::Active),
        "no request deadline was hit: {:?}",
        handle.state()
    );
    assert_eq!(status(&supervisor, &handle)["agentsAlive"], 0);
    let (done, _) = prompt_settled(&supervisor, &handle, &dir, &["--drip", "2"], "after cancel");
    assert_eq!(done["status"], "done", "the panel still works: {done}");
}

#[test]
fn h6_permission_and_answer_return_at_once() {
    let dir = scratch("h6-decide");
    let _guard = agents(&dir, "h6-decide");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor).unwrap();
    let (reply, _) = prompt_settled(&supervisor, &handle, &dir, &["--ask"], "write it");
    assert_eq!(reply["status"], "awaiting_permission");
    let started = Instant::now();
    let resumed = ok(&req(
        &supervisor,
        &handle,
        custom("permission"),
        json!({ "turn": 1, "requestId": "write-perm", "optionId": "allow" }),
    )
    .unwrap());
    assert!(
        started.elapsed() < Duration::from_millis(1_500),
        "permission answers at once"
    );
    assert_ne!(resumed["status"], "error", "{resumed}");
    let (done, _) = settled(&supervisor, &handle);
    assert_eq!(done["status"], "done", "{done}");
    assert!(wait_until(Duration::from_secs(1), || root(&dir)
        .join("notes.txt")
        .exists()));

    let (reply, _) = prompt_settled(&supervisor, &handle, &dir, &["--form"], "ask");
    assert_eq!(reply["status"], "awaiting_input");
    let started = Instant::now();
    let resumed = ok(&req(
        &supervisor,
        &handle,
        custom("answer"),
        json!({ "turn": 1, "requestId": "form-1", "value": { "name": "x", "count": 1 } }),
    )
    .unwrap());
    assert!(
        started.elapsed() < Duration::from_millis(1_500),
        "answer answers at once"
    );
    assert_ne!(resumed["status"], "error", "{resumed}");
    let (done, _) = settled_after(&supervisor, &handle, &json!("form-1"));
    assert_eq!(done["status"], "done", "{done}");
}

// ---------------------------------------------------------------------------------------------
// The acp side of H3 — oversized replies arrive (payload JSON) and stay bounded
// ---------------------------------------------------------------------------------------------

fn reply_bytes(reply: &Value) -> usize {
    reply.to_string().len()
}

#[test]
fn h3_acp_a_70_kib_prompt_a_long_title_usage_and_reason_all_arrive_bounded() {
    let dir = scratch("h3-acp");
    let _guard = agents(&dir, "h3-acp");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor).unwrap();
    open(&supervisor, &handle, &dir, &[]);
    let text = "p".repeat(70_000);
    let reply = ok(&req(
        &supervisor,
        &handle,
        custom("prompt"),
        json!({ "text": text }),
    )
    .unwrap());
    assert_eq!(
        reply["status"], "running",
        "a 70 KiB prompt is accepted: {reply}"
    );
    let (done, _) = settled(&supervisor, &handle);
    assert_eq!(done["status"], "done", "{done}");

    let (reply, _) = prompt_settled(&supervisor, &handle, &dir, &["--ask", "--bigtitle"], "x");
    assert_eq!(reply["status"], "awaiting_permission", "{reply}");
    eprintln!(
        "h3: awaiting_permission reply with a 70 KiB title: {} bytes",
        reply_bytes(&reply)
    );
    let title = reply["request"]["title"].as_str().unwrap_or_default();
    assert!(title.starts_with("Write notes.txt tttt"), "{title:.40}");
    assert!(
        title.len() <= scode_acp::turn::MAX_EVENT_TEXT + 3,
        "the agent's title is capped, not forwarded whole: {} bytes",
        title.len()
    );
    let refused = ok(&req(
        &supervisor,
        &handle,
        custom("permission"),
        json!({ "turn": 1, "requestId": "write-perm", "optionId": "reject" }),
    )
    .unwrap());
    assert_ne!(refused["status"], "error", "{refused}");
    settled_after(&supervisor, &handle, &json!("write-perm"));

    let (done, events) = prompt_settled(&supervisor, &handle, &dir, &["--bigusage"], "x");
    assert_eq!(done["status"], "done", "{done}");
    eprintln!(
        "h3: done reply with a 70 KiB usage update: {} bytes",
        reply_bytes(&done)
    );
    assert_eq!(done["usage"]["used"], 120);
    let note = done["usage"]["note"].as_str().unwrap_or_default();
    assert!(
        note.len() <= scode_acp::turn::MAX_EVENT_TEXT + 3,
        "the usage payload is capped: {} bytes",
        note.len()
    );
    assert!(events.iter().any(|e| e.kind_or() == "usage"));
}

trait KindOr {
    fn kind_or(&self) -> &str;
}

impl KindOr for Value {
    fn kind_or(&self) -> &str {
        self["kind"].as_str().unwrap_or_default()
    }
}

#[test]
fn h3_acp_a_stderr_line_over_64_kib_does_not_lose_the_error() {
    let dir = scratch("h3-stderr");
    let _guard = agents(&dir, "h3-stderr");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor).unwrap();
    open(
        &supervisor,
        &handle,
        &dir,
        &["--malformed", "--noisy-stderr"],
    );
    let started = ok(&req(
        &supervisor,
        &handle,
        custom("prompt"),
        json!({ "text": "x" }),
    )
    .unwrap());
    assert_eq!(started["status"], "running", "{started}");
    let (reply, _) = settled(&supervisor, &handle);
    let (code, message) = error_of(&reply);
    assert_eq!(code, ErrorCode::Parse, "{reply}");
    assert!(message.contains("ACP frame"), "{message}");
    assert!(message.contains("(stderr: "), "{message}");
    eprintln!(
        "h3: E_PARSE message with a 100 KiB stderr line: {} bytes",
        message.len()
    );
    assert!(
        message.len() <= scode_service::ipc::MAX_ERROR_MESSAGE,
        "the service bounds the tail itself: {} bytes",
        message.len()
    );
    assert!(
        message.ends_with(')'),
        "the message is cut by the service at a marker, not by the frame cap: …{}",
        &message[message.len().saturating_sub(24)..]
    );
    let still = status(&supervisor, &handle);
    assert_eq!(still["open"], true, "the service stayed healthy");
}

// ---------------------------------------------------------------------------------------------
// M17 — close must end a turn stuck writing to a deaf agent
// ---------------------------------------------------------------------------------------------

#[test]
fn m17_close_ends_a_turn_stuck_writing_to_a_deaf_agent() {
    let dir = scratch("m17-deaf");
    let _guard = agents(&dir, "m17-deaf");
    let script = dir.path().join(format!("{}.sh", mock_tag(&dir)));
    let agent = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/deaf_agent.sh");
    std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::os::unix::fs::symlink(agent, &script).unwrap();
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor).unwrap();
    let opened = req(
        &supervisor,
        &handle,
        Op::Open,
        json!({ "root": root(&dir), "trusted": true, "agent": { "command": script } }),
    )
    .unwrap();
    ok(&opened);
    let reply = ok(&req(
        &supervisor,
        &handle,
        custom("prompt"),
        json!({ "text": "p".repeat(200_000) }),
    )
    .unwrap());
    assert_eq!(reply["status"], "running");
    assert!(
        wait_until(Duration::from_secs(2), || deaf_sleepers() > 0),
        "the deaf agent is up"
    );
    let started = Instant::now();
    let closed = match req_timeout(
        &supervisor,
        &handle,
        Op::Close,
        json!({}),
        Duration::from_secs(6),
    ) {
        Ok(delivered) => ok(&delivered),
        Err(error) => panic!(
            "close must not hang on a worker stuck writing to an agent that ignores SIGINT: {error}"
        ),
    };
    let elapsed = started.elapsed();
    assert_eq!(closed["ok"], true);
    eprintln!("m17: close with a deaf agent took {elapsed:?}");
    assert!(elapsed < Duration::from_secs(5), "{elapsed:?}");
    assert!(
        wait_until(Duration::from_secs(2), || deaf_sleepers() == 0),
        "the deaf agent survived close: {} sleepers",
        deaf_sleepers()
    );
    assert!(mock_agents_alive_by_tag(&mock_tag(&dir)).is_empty());
    assert_eq!(status(&supervisor, &handle)["open"], false);
    let (done, _) = prompt_settled(&supervisor, &handle, &dir, &[], "after");
    assert_eq!(done["status"], "done", "the panel works again: {done}");
}

fn deaf_sleepers() -> usize {
    std::fs::read_dir("/proc")
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .filter(|entry| {
                    std::fs::read_to_string(entry.path().join("cmdline"))
                        .map(|c| c.replace('\0', " ").contains("sleep 1000.7319"))
                        .unwrap_or(false)
                })
                .count()
        })
        .unwrap_or(0)
}

fn mock_agents_alive_by_tag(tag: &str) -> Vec<i32> {
    let output = std::process::Command::new("pgrep")
        .args(["-f", tag])
        .output()
        .expect("pgrep");
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|l| l.trim().parse().ok())
        .filter(|pid| {
            std::fs::read_to_string(format!("/proc/{pid}/cmdline"))
                .map(|c| c.contains(tag))
                .unwrap_or(false)
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// M19 — the standard `plan` update
// ---------------------------------------------------------------------------------------------

#[test]
fn m19_the_standard_plan_update_is_emitted() {
    let ws = Workspace::new("m19-plan");
    let mut driver = prompting(&ws.root, false);
    let plan = Incoming::parse(
        r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"plan","plan":{"type":"items","planId":"plan","entries":[{"content":"Add tests","priority":"high","status":"pending"}]}}}}"#,
    )
    .unwrap();
    assert_eq!(driver.on_frame(plan).unwrap(), Progress::Running);
    let events = driver.take_events();
    let plan = events
        .iter()
        .find(|e| e.kind == "plan")
        .expect("a plan event");
    assert_eq!(plan.data["plan"]["entries"][0]["content"], "Add tests");
    let markdown = Incoming::parse(
        r##"{"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"plan","plan":{"type":"markdown","planId":"doc","content":"# Plan"}}}}"##,
    )
    .unwrap();
    assert_eq!(driver.on_frame(markdown).unwrap(), Progress::Running);
    assert_eq!(driver.take_events()[0].data["plan"]["content"], "# Plan");
}

// ---------------------------------------------------------------------------------------------
// M20 — the approval prompt shows every target, the raw input and a diff
// ---------------------------------------------------------------------------------------------

#[test]
fn m20_the_approval_prompt_carries_every_target_the_raw_input_and_a_bounded_diff() {
    let ws = Workspace::new("m20-prompt");
    let mut driver = prompting(&ws.root, false);
    let old = "x".repeat(40_000);
    let progress = driver
        .on_frame(permission(
            "e1",
            call(
                json!("edit"),
                &["a.txt", "src/b.txt", "a.txt"],
                Some(json!({ "path": "a.txt", "oldText": old, "newText": "y" })),
            ),
        ))
        .unwrap();
    let Progress::Interrupted(interrupt) = progress else {
        panic!("{progress:?}")
    };
    let wire = interrupt.to_json();
    assert_eq!(wire["target"], "a.txt", "the first target stays");
    assert_eq!(
        wire["targets"],
        json!(["a.txt", "src/b.txt"]),
        "every target, once"
    );
    assert_eq!(wire["rawInput"]["path"], "a.txt");
    let diff = &wire["diff"];
    assert_eq!(diff["new"], "y");
    let old_text = diff["old"].as_str().unwrap_or_default();
    assert!(old_text.starts_with("xxxx"), "{old_text:.40}");
    assert!(
        old_text.len() <= scode_acp::turn::MAX_EVENT_TEXT + 3,
        "the diff is bounded: {} bytes",
        old_text.len()
    );
    let _ = old;
}

// ---------------------------------------------------------------------------------------------
// acp LOWs
// ---------------------------------------------------------------------------------------------

#[test]
fn low_numeric_request_ids_can_be_answered() {
    let dir = scratch("low-numeric");
    let _guard = agents(&dir, "low-numeric");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor).unwrap();
    let (reply, _) = prompt_settled(
        &supervisor,
        &handle,
        &dir,
        &["--ask", "--numeric"],
        "write it",
    );
    assert_eq!(reply["status"], "awaiting_permission", "{reply}");
    assert_eq!(reply["request"]["requestId"], 7);
    let resumed = ok(&req(
        &supervisor,
        &handle,
        custom("permission"),
        json!({ "turn": 1, "requestId": 7, "optionId": "allow" }),
    )
    .unwrap());
    let (done, _) = settled_after(&supervisor, &handle, &json!(7));
    assert_eq!(done["status"], "done", "{resumed} {done}");
    assert!(wait_until(Duration::from_secs(1), || root(&dir)
        .join("notes.txt")
        .exists()));
}

#[test]
fn low_a_cancelled_first_turn_keeps_its_session() {
    let dir = scratch("low-session");
    let _guard = agents(&dir, "low-session");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor).unwrap();
    open(&supervisor, &handle, &dir, &["--drip", "6"]);
    ok(&req(
        &supervisor,
        &handle,
        custom("prompt"),
        json!({ "text": "one" }),
    )
    .unwrap());
    follow(&supervisor, &handle, Duration::from_secs(5), |r, ev| {
        r["status"] == "running" && ev.len() >= 4
    });
    assert!(wait_until(Duration::from_secs(2), || mock_pid(&dir)
        .is_some_and(proc_exists)));
    let pid = mock_pid(&dir).unwrap();
    assert_eq!(handle.bump_gen(), 1);
    assert!(wait_until(Duration::from_millis(2_500), || !proc_exists(
        pid
    )));
    follow(&supervisor, &handle, Duration::from_secs(2), |r, _| {
        r["status"] == "cancelled"
    });
    let second = ok(&req(
        &supervisor,
        &handle,
        custom("prompt"),
        json!({ "text": "two" }),
    )
    .unwrap());
    assert_eq!(second["status"], "running", "{second}");
    let (done, _) = settled(&supervisor, &handle);
    assert_eq!(done["status"], "done", "{done}");
    assert_eq!(
        mock_log(&dir),
        vec![
            "initialize",
            "session/new",
            "session/prompt",
            "initialize",
            "session/load",
            "session/prompt"
        ],
        "the session the agent confirmed is resumed after a cancelled turn"
    );
}

#[test]
fn low_null_locations_and_options_do_not_end_the_turn() {
    let ws = Workspace::new("low-null");
    let mut driver = prompting(&ws.root, false);
    let update = Incoming::parse(
        r#"{"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"tool_call","toolCallId":"c","kind":"edit","status":"pending","locations":null}}}"#,
    )
    .unwrap();
    assert!(matches!(
        update,
        Incoming::Update(SessionUpdate::ToolCall(_))
    ));
    assert_eq!(driver.on_frame(update).unwrap(), Progress::Running);
    assert_eq!(driver.take_events()[0].data["locations"], json!([]));
    let ask = Incoming::parse(
        r#"{"jsonrpc":"2.0","id":"p","method":"session/request_permission","params":{"toolCall":{"toolCallId":"c","kind":"edit","title":"Write","locations":null},"options":null}}"#,
    )
    .unwrap();
    let progress = driver.on_frame(ask).unwrap();
    assert!(
        is_ask(&progress),
        "no options: a legacy ask, not a violation: {progress:?}"
    );
    let Progress::Interrupted(interrupt) = &progress else {
        panic!("{progress:?}")
    };
    let Interrupt::Permission { legacy, .. } = interrupt.as_ref() else {
        panic!("{interrupt:?}")
    };
    assert!(*legacy);
}
