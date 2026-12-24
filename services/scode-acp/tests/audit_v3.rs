//! Audit v3 fix pass (`research/notes/audit-v3-fix-acp.md`): red-first tests of H8 (the
//! workspace permission boundary).

mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::*;
use scode_acp::turn::{Interrupt, Progress, TurnDriver};
use scode_acp::wire::{Id, Incoming};
use scode_service::ipc::Op;
use scode_service::supervisor::{ServiceHandle, Supervisor};
use serde_json::{Value, json};

struct Agents {
    tag: Tag,
    name: &'static str,
}

impl Drop for Agents {
    fn drop(&mut self) {
        if std::thread::panicking() {
            return;
        }
        if wait_until(Duration::from_secs(3), || self.tag.alive().is_empty()) {
            return;
        }
        panic!(
            "{}: mock agents still alive: {:?}",
            self.name,
            self.tag.alive()
        );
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
fn settled(supervisor: &Supervisor, handle: &ServiceHandle, reply: Value) -> Value {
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
    let reply = settled(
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
