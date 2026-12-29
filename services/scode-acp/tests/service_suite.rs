//! The ops of `scode-acp` through the real `ProcessSupervisor` and the real binary, with the
//! mock agent CLI. Every test ends with **0 agent processes** (asserted by [`Agents`]).
//! `prompt` returns at once (`running`); a turn is followed with `events` ([`settled`]).

mod common;

use std::time::{Duration, Instant};

use common::*;
use scode_proto::{ErrorCode, ScodeError};
use scode_service::ipc::{Op, Reply};
use scode_service::supervisor::{ServiceState, Supervisor};
use serde_json::{Value, json};

/// Asserts on drop that no mock agent of this test survived.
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

#[test]
fn untrusted_open_is_refused_and_no_agent_is_ever_spawned() {
    let dir = scratch("untrusted");
    let _guard = agents(&dir, "untrusted");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor).unwrap();
    let error = err(&req(
        &supervisor,
        &handle,
        Op::Open,
        open_params_trusted(&dir, &[], false, false),
    )
    .unwrap());
    assert_eq!(error.code, ErrorCode::Permission);
    assert_eq!(error.message, "workspace not trusted");
    let missing_flag = err(&req(
        &supervisor,
        &handle,
        Op::Open,
        json!({ "root": root(&dir), "agent": { "command": mock_exe(&dir) } }),
    )
    .unwrap());
    assert_eq!(missing_flag.code, ErrorCode::Permission);
    let st = status(&supervisor, &handle);
    assert_eq!(st["open"], false);
    assert_eq!(st["receipts"], json!([]));
    assert!(mock_agents_alive(&dir).is_empty());
    assert!(mock_pid(&dir).is_none(), "open never spawned the agent");
    assert!(!dir.path().join("mock.log").exists());
}

#[test]
fn bad_open_params_are_parse_errors() {
    let dir = scratch("params");
    let _guard = agents(&dir, "params");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor).unwrap();
    for (params, what) in [
        (
            json!({ "trusted": true, "agent": { "command": mock_exe(&dir) } }),
            "missing root",
        ),
        (
            json!({ "root": "relative/ws", "trusted": true, "agent": { "command": mock_exe(&dir) } }),
            "relative root",
        ),
        (
            json!({ "root": "/home/../etc", "trusted": true, "agent": { "command": mock_exe(&dir) } }),
            "dotdot root",
        ),
        (
            json!({ "root": root(&dir).join("missing"), "trusted": true, "agent": { "command": mock_exe(&dir) } }),
            "missing root dir",
        ),
        (
            json!({ "root": root(&dir), "trusted": true, "agent": { "command": "" } }),
            "empty command",
        ),
        (
            json!({ "root": root(&dir), "trusted": true, "agent": { "command": mock_exe(&dir), "args": "x" } }),
            "bad args",
        ),
        (
            json!({ "root": root(&dir), "trusted": true, "agent": { "command": mock_exe(&dir), "env": { "A": 1 } } }),
            "bad env",
        ),
        (
            json!({ "root": root(&dir), "trusted": true, "autoApprove": "yes", "agent": { "command": mock_exe(&dir) } }),
            "bad autoApprove",
        ),
    ] {
        let error = err(&req(&supervisor, &handle, Op::Open, params.clone()).unwrap());
        assert_eq!(error.code, ErrorCode::Parse, "{what}: {params}");
    }
    assert!(mock_agents_alive(&dir).is_empty());
    assert!(mock_pid(&dir).is_none());
}

#[test]
fn catalog_probes_the_agent_in_under_a_second_and_leaves_nothing_behind() {
    let dir = scratch("catalog");
    let _guard = agents(&dir, "catalog");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor).unwrap();
    let started = Instant::now();
    let catalog = ok(&req(
        &supervisor,
        &handle,
        custom("catalog"),
        agent_params(&dir, &[]),
    )
    .unwrap());
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_secs(1), "{elapsed:?}");
    assert_eq!(catalog["name"], "acp-mock-agent");
    assert_eq!(catalog["protocolVersion"], 1);
    assert_eq!(
        catalog["agentCapabilities"]["sessionCapabilities"]["load"],
        json!({})
    );
    assert_eq!(catalog["agentCapabilities"]["loadSession"], true);
    assert_eq!(
        catalog["configOptions"]["mode"]["options"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(catalog["models"]["available"][0]["modelId"], "mock-1");
    assert_eq!(
        catalog["commands"]["availableCommands"][0]["name"],
        "compact"
    );
    assert!(catalog["ms"].as_u64().unwrap() < 1_000);
    let st = status(&supervisor, &handle);
    assert_eq!(st["open"], false, "catalog does not open a panel");
    assert_eq!(st["agentsAlive"], 0);
    assert_no_agents(&dir, "catalog");
    let log = mock_log(&dir);
    assert_eq!(log, vec!["initialize", "session/new"]);
    let missing = err(&req(
        &supervisor,
        &handle,
        custom("catalog"),
        json!({ "agent": { "command": "/nonexistent/agent" }, "trusted": true, "root": root(&dir) }),
    )
    .unwrap());
    assert_eq!(missing.code, ErrorCode::Io);
}

#[test]
fn catalog_refuses_an_untrusted_workspace_before_spawning() {
    let dir = scratch("catalog-trust");
    let _guard = agents(&dir, "catalog-trust");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor).unwrap();
    let agent = json!({ "command": mock_exe(&dir), "env": { "ACP_MOCK_PIDFILE": pidfile(&dir), "ACP_MOCK_LOG": dir.path().join("mock.log") } });
    for (params, what) in [
        (
            json!({ "agent": agent, "root": root(&dir) }),
            "omitted trusted",
        ),
        (
            json!({ "agent": agent, "root": root(&dir), "trusted": false }),
            "trusted false",
        ),
        (
            json!({ "agent": agent, "root": root(&dir), "trusted": "true" }),
            "trusted not a bool",
        ),
    ] {
        let error = err(&req(&supervisor, &handle, custom("catalog"), params.clone()).unwrap());
        assert_eq!(error.code, ErrorCode::Permission, "{what}: {params}");
        assert_eq!(error.message, "workspace not trusted", "{what}");
    }
    assert!(mock_pid(&dir).is_none(), "catalog never spawned the agent");
    assert!(!dir.path().join("mock.log").exists());
    let st = status(&supervisor, &handle);
    assert_eq!(st["agentsAlive"], 0);
    let trusted = ok(&req(
        &supervisor,
        &handle,
        custom("catalog"),
        json!({ "agent": agent, "root": root(&dir), "trusted": true }),
    )
    .unwrap());
    assert_eq!(trusted["name"], "acp-mock-agent");
    assert_no_agents(&dir, "catalog-trust");
}

#[test]
fn clean_turn_is_done_with_three_messages_and_the_agent_is_dead_at_turn_end() {
    let dir = scratch("clean");
    let _guard = agents(&dir, "clean");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor).unwrap();
    let receipt = open(&supervisor, &handle, &dir, &[]);
    assert_eq!(receipt["receipt"]["workspace"], json!(root(&dir)));
    assert_eq!(receipt["receipt"]["command"], json!(mock_exe(&dir)));
    assert!(receipt["receipt"]["atMs"].as_u64().unwrap() > 1_600_000_000_000);
    assert!(mock_log(&dir).is_empty(), "open spawns nothing");
    let started = Instant::now();
    let reply = ok(&req(
        &supervisor,
        &handle,
        custom("prompt"),
        json!({ "text": "hello" }),
    )
    .unwrap());
    assert!(
        started.elapsed() < Duration::from_millis(1_500),
        "prompt answers at once: {:?}",
        started.elapsed()
    );
    assert_eq!(reply["status"], "running", "{reply}");
    assert_eq!(reply["turn"], 1);
    let (reply, events) = settled(&supervisor, &handle);
    assert_eq!(reply["status"], "done");
    assert_eq!(reply["turn"], 1);
    assert_eq!(reply["stopReason"], "end_turn");
    assert_eq!(reply["usage"]["used"], 120);
    assert!(reply["next"].is_null(), "{}", reply);
    let kinds: Vec<&str> = events
        .iter()
        .map(|e| e["kind"].as_str().unwrap_or(""))
        .collect();
    assert_eq!(
        kinds,
        vec!["agent_message", "agent_message", "agent_message", "usage"]
    );
    let texts: Vec<&str> = events
        .iter()
        .filter(|e| e["kind"] == "agent_message")
        .map(|e| e["text"].as_str().unwrap_or(""))
        .collect();
    assert_eq!(texts, vec!["Hello ", "from ", "mock"]);
    let seqs: Vec<u64> = events.iter().map(|e| e["seq"].as_u64().unwrap()).collect();
    assert_eq!(seqs, vec![1, 2, 3, 4]);
    let pid = mock_pid(&dir).expect("pidfile");
    assert!(!proc_exists(pid), "the agent was killed at turn end");
    let st = status(&supervisor, &handle);
    assert_eq!(st["turns"], 1);
    assert_eq!(st["agentsAlive"], 0);
    assert_eq!(st["open"], true);
    assert_eq!(st["root"], json!(root(&dir)));
    assert_eq!(st["receipts"].as_array().unwrap().len(), 1);
    assert_eq!(
        mock_log(&dir),
        vec!["initialize", "session/new", "session/prompt"]
    );
    let second = ok(&req(
        &supervisor,
        &handle,
        custom("prompt"),
        json!({ "text": "again" }),
    )
    .unwrap());
    assert_eq!(second["status"], "running");
    assert_eq!(second["turn"], 2);
    let (second, events) = settled(&supervisor, &handle);
    assert_eq!(second["status"], "done");
    assert_eq!(
        events[0]["seq"], 5,
        "sequence numbers are monotonic across turns"
    );
    assert_eq!(
        mock_log(&dir)[3..],
        vec!["initialize", "session/load", "session/prompt"],
        "the advertised session is resumed"
    );
    assert!(!proc_exists(mock_pid(&dir).unwrap()));
    let events = ok(&req(
        &supervisor,
        &handle,
        custom("events"),
        json!({ "cursor": 5 }),
    )
    .unwrap());
    assert_eq!(events["turn"], 2);
    assert_eq!(events["events"].as_array().unwrap().len(), 4);
    assert!(events["next"].is_null());
}

#[test]
fn permission_ask_carries_the_agent_option_ids_and_the_choice_decides_the_write() {
    let dir = scratch("ask");
    let _guard = agents(&dir, "ask");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor).unwrap();
    let (reply, _) = prompt_settled(&supervisor, &handle, &dir, &["--ask"], "write it");
    assert_eq!(reply["status"], "awaiting_permission");
    assert_eq!(reply["request"]["requestId"], "write-perm");
    assert_eq!(reply["request"]["tool"], Value::Null);
    assert_eq!(reply["request"]["kind"], "edit");
    assert_eq!(reply["request"]["target"], "notes.txt");
    assert_eq!(
        reply["request"]["options"],
        json!([
            { "optionId": "allow", "name": "Allow", "kind": "allow_once" },
            { "optionId": "reject", "name": "Reject", "kind": "reject_once" }
        ])
    );
    assert!(reply["reason"].as_str().unwrap().contains("needs consent"));
    let st = status(&supervisor, &handle);
    assert_eq!(st["agentsAlive"], 1, "the agent waits for the answer");
    assert!(proc_exists(mock_pid(&dir).unwrap()));
    let wrong = err(&req(
        &supervisor,
        &handle,
        custom("permission"),
        json!({ "turn": 1, "requestId": "write-perm", "optionId": "maybe" }),
    )
    .unwrap());
    assert_eq!(wrong.code, ErrorCode::Parse);
    let wrong_turn = err(&req(
        &supervisor,
        &handle,
        custom("permission"),
        json!({ "turn": 7, "requestId": "write-perm", "optionId": "allow" }),
    )
    .unwrap());
    assert_eq!(wrong_turn.code, ErrorCode::Parse);
    let resumed = ok(&req(
        &supervisor,
        &handle,
        custom("permission"),
        json!({ "turn": 1, "requestId": "write-perm", "optionId": "reject" }),
    )
    .unwrap());
    assert_ne!(resumed["status"], "error", "{resumed}");
    let (resumed, events) = settled_after(&supervisor, &handle, &json!("write-perm"));
    assert_eq!(resumed["status"], "done");
    assert!(
        !root(&dir).join("notes.txt").exists(),
        "rejected write did not happen"
    );
    let decisions: Vec<Value> = events
        .iter()
        .filter(|e| e["kind"] == "permission")
        .map(|e| e["data"]["decision"].clone())
        .collect();
    assert_eq!(decisions, vec![json!("ask"), json!("deny")]);
    let failed: Vec<&str> = events
        .iter()
        .filter(|e| e["kind"] == "tool_call_update")
        .map(|e| e["data"]["status"].as_str().unwrap_or(""))
        .collect();
    assert_eq!(failed, vec!["failed"]);
    let pid = mock_pid(&dir).unwrap();
    assert!(
        wait_until(Duration::from_secs(2), || !proc_exists(pid)),
        "agent killed at turn end"
    );
    assert_eq!(status(&supervisor, &handle)["agentsAlive"], 0);
    close(&supervisor, &handle);

    let handle = spawn(&supervisor).unwrap();
    let (reply, _) = prompt_settled(&supervisor, &handle, &dir, &["--ask"], "write it");
    assert_eq!(reply["status"], "awaiting_permission");
    let resumed = ok(&req(
        &supervisor,
        &handle,
        custom("permission"),
        json!({ "turn": 1, "requestId": "write-perm", "optionId": "allow" }),
    )
    .unwrap());
    assert_ne!(resumed["status"], "error", "{resumed}");
    let (resumed, _) = settled_after(&supervisor, &handle, &json!("write-perm"));
    assert_eq!(resumed["status"], "done");
    assert!(
        wait_until(Duration::from_secs(1), || root(&dir)
            .join("notes.txt")
            .exists()),
        "allowed write ran"
    );
    let _ = std::fs::remove_file(root(&dir).join("notes.txt"));
}

#[test]
fn auto_approve_only_short_circuits_the_ask() {
    let dir = scratch("auto");
    let _guard = agents(&dir, "auto");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor).unwrap();
    let opened = req(
        &supervisor,
        &handle,
        Op::Open,
        open_params_trusted(&dir, &["--ask"], true, true),
    )
    .unwrap();
    assert_eq!(ok(&opened)["receipt"]["command"], json!(mock_exe(&dir)));
    ok(&req(
        &supervisor,
        &handle,
        custom("prompt"),
        json!({ "text": "write it" }),
    )
    .unwrap());
    let (reply, _) = settled(&supervisor, &handle);
    assert_eq!(
        reply["status"], "done",
        "auto-allowed write did not interrupt: {reply}"
    );
    assert!(wait_until(Duration::from_secs(1), || root(&dir)
        .join("notes.txt")
        .exists()));
    assert_eq!(status(&supervisor, &handle)["agent"]["autoApprove"], true);
    close(&supervisor, &handle);

    let handle = spawn(&supervisor).unwrap();
    let (reply, events) = prompt_settled(&supervisor, &handle, &dir, &["--evil"], "x");
    assert_eq!(reply["status"], "done");
    let decisions: Vec<Value> = events
        .iter()
        .filter(|e| e["kind"] == "permission")
        .map(|e| e["data"]["decision"].clone())
        .collect();
    assert_eq!(
        decisions,
        vec![json!("deny")],
        "auto-approve never allows a path outside the root"
    );
}

#[test]
fn outside_root_targets_are_denied_without_asking() {
    let dir = scratch("evil");
    let _guard = agents(&dir, "evil");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor).unwrap();
    let (reply, events) = prompt_settled(&supervisor, &handle, &dir, &["--evil"], "do it");
    assert_eq!(reply["status"], "done", "{reply}");
    assert!(reply["request"].is_null(), "the host was never asked");
    let permission_events: Vec<Value> = events
        .iter()
        .filter(|e| e["kind"] == "permission")
        .cloned()
        .collect();
    assert_eq!(permission_events.len(), 1);
    assert_eq!(permission_events[0]["data"]["decision"], "deny");
    assert!(
        permission_events[0]["data"]["reason"]
            .as_str()
            .unwrap()
            .contains("outside the workspace")
    );
    assert!(!std::path::Path::new("/etc/outside.txt").exists());
}

#[test]
fn elicitation_forms_are_typed_and_wrong_answers_are_parse_errors() {
    let dir = scratch("form");
    let _guard = agents(&dir, "form");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor).unwrap();
    let (reply, _) = prompt_settled(&supervisor, &handle, &dir, &["--form"], "ask me");
    assert_eq!(reply["status"], "awaiting_input");
    assert_eq!(reply["request"]["requestId"], "form-1");
    assert_eq!(reply["request"]["title"], "Which file?");
    assert_eq!(reply["request"]["approval"], false);
    assert_eq!(reply["request"]["fields"].as_array().unwrap().len(), 2);
    let fields = reply["request"]["fields"].as_array().unwrap().clone();
    let field = |name: &str| {
        fields
            .iter()
            .find(|f| f["name"] == name)
            .unwrap_or_else(|| panic!("field {name}"))
            .clone()
    };
    assert_eq!(field("name")["kind"], "text");
    assert_eq!(field("name")["required"], true);
    assert_eq!(field("count")["kind"], "integer");
    assert_eq!(field("count")["required"], false);
    let wrong = err(&req(
        &supervisor,
        &handle,
        custom("answer"),
        json!({ "turn": 1, "requestId": "form-1", "value": { "name": "x", "count": "three" } }),
    )
    .unwrap());
    assert_eq!(wrong.code, ErrorCode::Parse);
    assert!(wrong.message.contains("Count"), "{}", wrong.message);
    let missing = err(&req(
        &supervisor,
        &handle,
        custom("answer"),
        json!({ "turn": 1, "requestId": "form-1", "value": { "count": 2 } }),
    )
    .unwrap());
    assert_eq!(missing.code, ErrorCode::Parse);
    let not_object = err(&req(
        &supervisor,
        &handle,
        custom("answer"),
        json!({ "turn": 1, "requestId": "form-1", "value": 3 }),
    )
    .unwrap());
    assert_eq!(not_object.code, ErrorCode::Parse);
    let resumed = ok(&req(
        &supervisor,
        &handle,
        custom("answer"),
        json!({ "turn": 1, "requestId": "form-1", "value": { "name": "notes.txt", "count": 2 } }),
    )
    .unwrap());
    assert_ne!(resumed["status"], "error", "{resumed}");
    let (resumed, events) = settled_after(&supervisor, &handle, &json!("form-1"));
    assert_eq!(resumed["status"], "done");
    let texts: Vec<String> = events
        .iter()
        .map(|e| e["text"].as_str().unwrap_or("").to_owned())
        .collect();
    assert!(
        texts
            .iter()
            .any(|t| t.starts_with("answered: ") && t.contains("\"count\":2")),
        "{texts:?}"
    );
}

#[test]
fn a_deadline_on_a_busy_worker_kills_and_quarantines_the_service_until_release() {
    let dir = scratch("hang");
    let _guard = agents(&dir, "hang");
    let doc = doc_fd();
    let supervisor = std::sync::Arc::new(Supervisor::new(config(&dir)));
    let handle = spawn_with(&supervisor, dup_doc(&doc)).unwrap();
    let root = root(&dir);
    let agent = json!({ "command": mock_exe(&dir), "args": ["--mute"], "env": { "ACP_MOCK_PIDFILE": pidfile(&dir) } });
    let started = Instant::now();
    let waiter = {
        let supervisor = std::sync::Arc::clone(&supervisor);
        let handle = handle.clone();
        std::thread::spawn(move || {
            req_timeout(
                &supervisor,
                &handle,
                custom("catalog"),
                json!({ "agent": agent, "trusted": true, "root": root }),
                Duration::from_millis(500),
            )
        })
    };
    assert!(
        wait_until(Duration::from_millis(450), || mock_pid(&dir)
            .is_some_and(proc_exists)),
        "the probed agent is alive and silent: pidfile={:?}",
        mock_pid(&dir)
    );
    let error = match waiter.join().unwrap() {
        Ok(delivered) => panic!("unexpected reply {:?}", delivered.reply),
        Err(error) => error,
    };
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_millis(450) && elapsed < Duration::from_secs(3),
        "{elapsed:?}"
    );
    assert_eq!(error.code, ErrorCode::Timeout);
    assert_eq!(error.message, "deadline");
    assert_eq!(error.detail.as_deref(), Some("deadline:500"), "{error}");
    assert!(
        wait_until(Duration::from_secs(3), || handle.reaped()),
        "the service was killed"
    );
    assert_no_agents(&dir, "hang deadline");
    assert!(
        wait_until(Duration::from_secs(2), || !mock_pid(&dir)
            .is_some_and(proc_exists)),
        "the probe's agent died with the service (stdin EOF)"
    );
    assert!(
        matches!(handle.state(), ServiceState::Quarantined { .. }),
        "{:?}",
        handle.state()
    );
    let again = match spawn_with(&supervisor, dup_doc(&doc)) {
        Ok(_) => panic!("quarantine is sticky"),
        Err(error) => error,
    };
    assert!(again.message.contains("quarantin"), "{again}");
    assert!(supervisor.release_quarantine(handle.key()));
    let handle = spawn_with(&supervisor, dup_doc(&doc)).unwrap();
    let (reply, _) = prompt_settled(&supervisor, &handle, &dir, &[], "after release");
    assert_eq!(reply["status"], "done");
}

#[test]
fn malformed_agent_output_is_a_parse_error_and_the_turn_errors() {
    let dir = scratch("malformed");
    let _guard = agents(&dir, "malformed");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor).unwrap();
    open(&supervisor, &handle, &dir, &["--malformed"]);
    let (reply, _) = settled_after_prompt(&supervisor, &handle, "x");
    let (code, message) = turn_error(&reply);
    assert_eq!(code, ErrorCode::Parse);
    assert!(message.contains("ACP frame"), "{message}");
    assert_no_agents(&dir, "malformed");
    let (reply, _) = settled_after_prompt(&supervisor, &handle, "y");
    let (code, _) = turn_error(&reply);
    assert_eq!(code, ErrorCode::Parse, "the mock keeps writing garbage");
    let (reply, _) = turn_events(&supervisor, &handle);
    assert_eq!(reply["turn"], 2);
}

/// `prompt` then [`settled`]: the final reply and the turn's events.
fn settled_after_prompt(
    supervisor: &Supervisor,
    handle: &scode_service::supervisor::ServiceHandle,
    text: &str,
) -> (Value, Vec<Value>) {
    let reply = ok(&req(
        supervisor,
        handle,
        custom("prompt"),
        json!({ "text": text }),
    )
    .unwrap());
    assert_eq!(reply["status"], "running", "{reply}");
    settled(supervisor, handle)
}

/// `(code, message)` of the `error` field of an `error` reply.
fn turn_error(reply: &Value) -> (ErrorCode, String) {
    assert_eq!(reply["status"], "error", "{reply}");
    (
        serde_json::from_value(reply["error"]["code"].clone()).expect("error code"),
        reply["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
    )
}

#[test]
fn agent_crash_is_cancelled_with_the_exit_code() {
    let dir = scratch("crash");
    let _guard = agents(&dir, "crash");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor).unwrap();
    open(&supervisor, &handle, &dir, &["--crash"]);
    let (reply, events) = settled_after_prompt(&supervisor, &handle, "x");
    let (code, message) = turn_error(&reply);
    assert_eq!(code, ErrorCode::Cancelled);
    assert_eq!(message, "agent exited 3");
    assert_no_agents(&dir, "crash");
    assert_eq!(events.len(), 1, "the chunk before the crash was delivered");
}

#[test]
fn cancel_mid_turn_kills_the_agent_within_2_5_s() {
    let dir = scratch("cancel");
    let _guard = agents(&dir, "cancel");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor).unwrap();
    let (reply, _) = prompt_settled(&supervisor, &handle, &dir, &["--ask"], "write it");
    assert_eq!(reply["status"], "awaiting_permission");
    let pid = mock_pid(&dir).unwrap();
    assert!(proc_exists(pid));
    let started = Instant::now();
    assert_eq!(handle.bump_gen(), 1, "cancel is a generation bump");
    assert_eq!(handle.generation(), 1);
    assert!(
        wait_until(Duration::from_millis(2_500), || !proc_exists(pid)),
        "SIGINT → SIGKILL to the agent's pgid"
    );
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_millis(2_500), "{elapsed:?}");
    let (reply, events) = follow(&supervisor, &handle, Duration::from_secs(2), |r, _| {
        r["status"] == "cancelled"
    });
    assert_eq!(reply["turn"], 1);
    let event_kinds: Vec<&str> = events
        .iter()
        .map(|e| e["kind"].as_str().unwrap_or(""))
        .collect();
    assert_eq!(
        event_kinds,
        vec![
            "agent_message",
            "agent_message",
            "agent_message",
            "permission"
        ]
    );
    let late = err(&req(
        &supervisor,
        &handle,
        custom("permission"),
        json!({ "turn": 1, "requestId": "write-perm", "optionId": "allow" }),
    )
    .unwrap());
    assert_eq!(late.code, ErrorCode::Parse);
    assert_eq!(
        handle.bump_gen(),
        2,
        "cancelling a settled turn is harmless"
    );
    let (reply, _) = follow(&supervisor, &handle, Duration::from_secs(2), |r, _| {
        r["status"] == "cancelled"
    });
    assert_eq!(reply["turn"], 1, "{reply}");
    let next = ok(&req(
        &supervisor,
        &handle,
        custom("prompt"),
        json!({ "text": "again" }),
    )
    .unwrap());
    assert_eq!(next["status"], "running", "a fresh turn asks again");
    assert_eq!(next["turn"], 2);
    let (next, events) = settled(&supervisor, &handle);
    assert_eq!(next["status"], "awaiting_permission");
    let event_kinds: Vec<&str> = events
        .iter()
        .map(|e| e["kind"].as_str().unwrap_or(""))
        .collect();
    assert_eq!(
        event_kinds,
        vec![
            "agent_message",
            "agent_message",
            "agent_message",
            "permission"
        ],
        "the new turn's events start from its own first event"
    );
}

#[test]
fn events_are_paged_by_next_cursors() {
    let dir = scratch("paging");
    let _guard = agents(&dir, "paging");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor).unwrap();
    let (reply, events) = prompt_settled(&supervisor, &handle, &dir, &["--flood", "450"], "x");
    assert_eq!(reply["status"], "done");
    assert_eq!(events.len(), 3 + 450 + 1, "3 chunks + flood + usage");
    let first = ok(&req(
        &supervisor,
        &handle,
        custom("events"),
        json!({ "cursor": 0 }),
    )
    .unwrap());
    let first_events = first["events"].as_array().unwrap();
    assert_eq!(first_events.len(), 200, "≤ 200 per reply");
    assert_eq!(first_events[0]["seq"], 1);
    let mut cursor = first["next"].as_u64().expect("next cursor");
    let mut total = first_events.len();
    let mut pages = 1;
    loop {
        let page = ok(&req(
            &supervisor,
            &handle,
            custom("events"),
            json!({ "cursor": cursor }),
        )
        .unwrap());
        let events = page["events"].as_array().unwrap();
        assert!(!events.is_empty());
        assert_eq!(events[0]["seq"], cursor);
        total += events.len();
        pages += 1;
        match page["next"].as_u64() {
            Some(next) => cursor = next,
            None => break,
        }
    }
    assert_eq!(total, 3 + 450 + 1, "3 chunks + flood + usage");
    assert!(pages >= 3, "{pages}");
    let mut streamed = 0usize;
    let mut first = None;
    loop {
        let page = ok(&req(&supervisor, &handle, custom("events"), json!({})).unwrap());
        let events = page["events"].as_array().unwrap();
        if first.is_none() {
            first = events.first().map(|e| e["seq"].as_u64().unwrap());
        }
        streamed += events.len();
        if page["next"].is_null() {
            break;
        }
    }
    assert_eq!(
        first,
        Some(1),
        "events without a cursor start after the last auto-delivered event (none here)"
    );
    assert_eq!(streamed, 3 + 450 + 1, "and page through the whole turn");
    let again = ok(&req(&supervisor, &handle, custom("events"), json!({})).unwrap());
    assert!(
        again["events"].as_array().unwrap().is_empty(),
        "then continue from there: {again}"
    );
    let from_ten = ok(&req(
        &supervisor,
        &handle,
        custom("events"),
        json!({ "cursor": 10 }),
    )
    .unwrap());
    assert_eq!(from_ten["events"][0]["seq"], 10);
    assert_eq!(from_ten["dropped"], 0);
    let last = ok(&req(
        &supervisor,
        &handle,
        custom("events"),
        json!({ "cursor": 454 }),
    )
    .unwrap());
    assert_eq!(last["events"][0]["kind"], "usage");
    let tail = ok(&req(
        &supervisor,
        &handle,
        custom("events"),
        json!({ "cursor": 455 }),
    )
    .unwrap());
    assert_eq!(tail["events"].as_array().unwrap().len(), 0);
}

#[test]
fn close_kills_the_agent_clears_receipts_and_reopens() {
    let dir = scratch("close");
    let _guard = agents(&dir, "close");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor).unwrap();
    let (reply, _) = prompt_settled(&supervisor, &handle, &dir, &["--ask"], "write it");
    assert_eq!(reply["status"], "awaiting_permission");
    let pid = mock_pid(&dir).unwrap();
    assert!(proc_exists(pid));
    close(&supervisor, &handle);
    assert!(!proc_exists(pid), "close killed the waiting agent");
    let st = status(&supervisor, &handle);
    assert_eq!(st["open"], false);
    assert_eq!(st["receipts"], json!([]));
    assert_eq!(st["agentsAlive"], 0);
    let closed = err(&req(
        &supervisor,
        &handle,
        custom("prompt"),
        json!({ "text": "x" }),
    )
    .unwrap());
    assert_eq!(closed.code, ErrorCode::Parse);
    let (reply, _) = prompt_settled(&supervisor, &handle, &dir, &[], "reopened");
    assert_eq!(reply["status"], "done");
    assert_eq!(
        status(&supervisor, &handle)["receipts"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn unknown_ops_and_bad_params_are_parse_errors_and_the_service_keeps_serving() {
    let dir = scratch("ops");
    let _guard = agents(&dir, "ops");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor).unwrap();
    let unknown = err(&req(&supervisor, &handle, custom("steer"), json!({})).unwrap());
    assert_eq!(unknown.code, ErrorCode::Parse);
    assert!(unknown.message.contains("unknown operation"));
    let unsupported = err(&req(&supervisor, &handle, Op::Render, json!({})).unwrap());
    assert_eq!(unsupported.code, ErrorCode::Parse);
    let no_open = err(&req(
        &supervisor,
        &handle,
        custom("prompt"),
        json!({ "text": "x" }),
    )
    .unwrap());
    assert_eq!(no_open.code, ErrorCode::Parse);
    open(&supervisor, &handle, &dir, &[]);
    let bad_text = err(&req(&supervisor, &handle, custom("prompt"), json!({ "text": 5 })).unwrap());
    assert_eq!(bad_text.code, ErrorCode::Parse);
    let bad_cursor = err(&req(
        &supervisor,
        &handle,
        custom("events"),
        json!({ "cursor": "x" }),
    )
    .unwrap());
    assert_eq!(bad_cursor.code, ErrorCode::Parse);
    let still = ok(&req(&supervisor, &handle, Op::Status, json!({})).unwrap());
    assert_eq!(still["open"], true);
    assert!(still["threads"].as_u64().unwrap() >= 3);
}

#[test]
fn receipts_are_bounded_to_64_across_reopens() {
    let dir = scratch("receipts");
    let _guard = agents(&dir, "receipts");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor).unwrap();
    for _ in 0..70 {
        let opened = req(&supervisor, &handle, Op::Open, open_params(&dir, &[])).unwrap();
        ok(&opened);
    }
    let st = status(&supervisor, &handle);
    assert_eq!(st["receipts"].as_array().unwrap().len(), 64);
    assert!(
        mock_agents_alive(&dir).is_empty(),
        "open alone never spawns an agent"
    );
}

#[test]
fn service_errors_are_typed_scode_errors() {
    let error = ScodeError::new(ErrorCode::Parse, "x");
    assert!(is_code(&error, ErrorCode::Parse));
    match Reply::error(1, 0, scode_service::ipc::WireError::from_scode(&error)) {
        Reply::Err(_) => {}
        Reply::Ok(_) => panic!("expected error reply"),
    }
}
