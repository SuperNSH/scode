//! The permission screen: read-only inside the roots auto-allowed; `..`/absolute outside the
//! roots denied without asking; protected-home scans denied; writes ask with the agent's own
//! option ids; `autoApprove` only short-circuits the ask. Typed elicitation validation.

use std::path::PathBuf;

use serde_json::json;

use scode_acp::permission::{
    Decision, FieldKind, evaluate, is_read_only_tool, question_from_schema, validate_answer,
    verdict_of,
};
use scode_acp::turn::{AgentSpec, Progress, TurnDriver, TurnEnd};
use scode_acp::wire::{Id, Incoming};

fn roots() -> Vec<PathBuf> {
    vec![PathBuf::from("/ws/proj")]
}

fn d(tool: Option<&str>, kind: Option<&str>, targets: &[&str], auto: bool) -> Decision {
    evaluate(tool, kind, targets, None, auto, &roots()).0
}

#[test]
fn read_only_inside_root_is_auto_allowed() {
    assert_eq!(
        d(Some("read_file"), None, &["src/lib.rs"], false),
        Decision::Allow
    );
    assert_eq!(
        d(Some("Read"), None, &["/ws/proj/src/lib.rs"], false),
        Decision::Allow
    );
    assert_eq!(
        d(Some("mcp__srv__grep"), None, &["src/../README.md"], false),
        Decision::Allow
    );
    assert_eq!(
        d(Some("bash"), Some("read"), &["notes.txt"], false),
        Decision::Allow
    );
    assert!(is_read_only_tool(Some("ls -la src"), None));
    assert!(is_read_only_tool(Some("anything"), Some("search")));
    assert!(!is_read_only_tool(Some("edit"), None));
    assert!(!is_read_only_tool(Some("Write-File"), None));
}

#[test]
fn outside_root_is_denied_without_asking_even_for_reads_and_auto_approve() {
    for target in [
        "../etc/passwd",
        "/etc/passwd",
        "src/../../x",
        "C:\\x",
        "\\\\server\\x",
        "~/secrets",
    ] {
        assert_eq!(
            d(Some("read_file"), None, &[target], false),
            Decision::Deny,
            "{target}"
        );
        assert_eq!(
            d(Some("edit"), None, &[target], true),
            Decision::Deny,
            "{target}"
        );
    }
    let (decision, reason) = evaluate(Some("edit"), None, &["../outside"], None, true, &roots());
    assert_eq!(decision, Decision::Deny);
    assert!(reason.contains("outside the workspace"), "{reason}");
}

#[test]
fn protected_home_scans_are_denied() {
    assert_eq!(
        d(Some("find ~ -name id_rsa"), None, &[], true),
        Decision::Deny
    );
    assert_eq!(
        d(Some("rg secret ~/Documents"), None, &[], true),
        Decision::Deny
    );
    assert_eq!(d(Some("ls $HOME"), None, &[], true), Decision::Deny);
    assert_eq!(
        d(Some("grep -r TODO src"), None, &[], true),
        Decision::Ask,
        "no target is never auto-allowed"
    );
}

#[test]
fn writes_ask_and_carry_the_agents_option_ids() {
    assert_eq!(d(Some("edit"), None, &["src/lib.rs"], false), Decision::Ask);
    assert_eq!(d(Some("bash"), None, &[], false), Decision::Ask);
    assert_eq!(
        d(Some("bash"), None, &[], true),
        Decision::Ask,
        "no target, even under autoApprove"
    );
    assert_eq!(
        d(Some("edit"), None, &["src/lib.rs"], true),
        Decision::Allow
    );
    assert_eq!(d(Some("edit"), None, &["../x"], true), Decision::Deny);
    assert_eq!(
        verdict_of("allow", Some("allow_once")),
        scode_acp::permission::Verdict::Allow
    );
    assert_eq!(
        verdict_of("reject", Some("reject_once")),
        scode_acp::permission::Verdict::Deny
    );
    assert_eq!(
        verdict_of("allow_x", None),
        scode_acp::permission::Verdict::Allow
    );
}

fn permission_frame(option_ids: &[(&str, &str)], path: &str) -> Incoming {
    let options: Vec<_> = option_ids
        .iter()
        .map(|(id, kind)| json!({ "optionId": id, "name": id, "kind": kind }))
        .collect();
    Incoming::parse(
        &json!({
            "jsonrpc": "2.0", "id": "p1", "method": "session/request_permission",
            "params": { "sessionId": "s", "toolCall": { "toolCallId": "t1", "kind": "edit", "title": "Write", "locations": [{ "path": path }] }, "options": options }
        })
        .to_string(),
    )
    .unwrap()
}

fn prompting(auto: bool) -> TurnDriver {
    let mut driver = TurnDriver::new(std::path::Path::new("/ws/proj"), None, auto, "hi");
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
    driver
}

#[test]
fn driver_asks_with_the_agent_option_ids_and_resumes_with_the_host_choice() {
    let mut driver = prompting(false);
    let progress = driver
        .on_frame(permission_frame(
            &[("yes", "allow_once"), ("no", "reject_once")],
            "notes.txt",
        ))
        .unwrap();
    let Progress::Interrupted(interrupt) = progress else {
        panic!("{progress:?}")
    };
    let wire = interrupt.to_json();
    assert_eq!(wire["options"][0]["optionId"], "yes");
    assert_eq!(wire["options"][1]["optionId"], "no");
    assert_eq!(wire["target"], "notes.txt");
    assert!(
        driver.decide(&Id::Text("p1".into()), "maybe").is_err(),
        "unknown optionId"
    );
    assert!(
        driver.decide(&Id::Text("other".into()), "yes").is_err(),
        "wrong request id"
    );
    assert_eq!(
        driver.decide(&Id::Text("p1".into()), "no").unwrap(),
        Progress::Running
    );
    let out = driver.take_out();
    assert_eq!(out.len(), 1);
    assert!(out[0].contains("\"optionId\":\"no\""), "{}", out[0]);
    let events = driver.take_events();
    assert_eq!(events.iter().filter(|e| e.kind == "permission").count(), 2);
    assert_eq!(
        driver
            .on_frame(Incoming::Reply(
                Id::Number(3),
                Ok(json!({ "stopReason": "end_turn" }))
            ))
            .unwrap(),
        Progress::Finished(TurnEnd::Done {
            stop_reason: "end_turn".into()
        })
    );
}

#[test]
fn driver_denies_outside_root_and_auto_allows_reads_without_interrupting() {
    let mut driver = prompting(false);
    assert_eq!(
        driver
            .on_frame(permission_frame(&[("y", "allow_once")], "../../etc/passwd"))
            .unwrap(),
        Progress::Running
    );
    let out = driver.take_out();
    assert!(out[0].contains("cancelled"), "{}", out[0]);
    let events = driver.take_events();
    assert_eq!(events.last().unwrap().data["decision"], "deny");
    let read = Incoming::parse(
        &json!({ "jsonrpc": "2.0", "id": "p2", "method": "session/request_permission", "params": { "toolCall": { "kind": "read", "locations": [{ "path": "/ws/proj/README.md" }] }, "options": [{ "optionId": "ok", "name": "ok", "kind": "allow_once" }] } })
            .to_string(),
    )
    .unwrap();
    assert_eq!(driver.on_frame(read).unwrap(), Progress::Running);
    assert!(driver.take_out()[0].contains("\"ok\""));
}

#[test]
fn auto_approve_short_circuits_only_the_ask() {
    let mut driver = prompting(true);
    assert_eq!(
        driver
            .on_frame(permission_frame(
                &[("y", "allow_once"), ("n", "reject_once")],
                "notes.txt"
            ))
            .unwrap(),
        Progress::Running
    );
    assert!(driver.take_out()[0].contains("\"y\""));
    assert_eq!(
        driver
            .on_frame(permission_frame(&[("y", "allow_once")], "/etc/passwd"))
            .unwrap(),
        Progress::Running
    );
    assert!(
        driver.take_out()[0].contains("cancelled"),
        "outside the root is never allowed"
    );
}

#[test]
fn approval_forms_auto_accept_only_under_auto_approve() {
    let mut driver = prompting(true);
    let approval = Incoming::parse(
        &json!({ "jsonrpc": "2.0", "id": 9, "method": "elicitation/create", "params": { "mode": "approval", "message": "Run?" } }).to_string(),
    )
    .unwrap();
    assert_eq!(driver.on_frame(approval).unwrap(), Progress::Running);
    assert!(driver.take_out()[0].contains("\"accept\""));
    let mut driver = prompting(false);
    let approval = Incoming::parse(
        &json!({ "jsonrpc": "2.0", "id": 9, "method": "elicitation/create", "params": { "mode": "approval", "message": "Run?" } }).to_string(),
    )
    .unwrap();
    let Progress::Interrupted(interrupt) = driver.on_frame(approval).unwrap() else {
        panic!()
    };
    assert_eq!(interrupt.to_json()["approval"], true);
    assert!(
        driver.answer(&Id::Number(9), &json!({ "x": 1 })).is_err(),
        "approval forms take a string action"
    );
    assert_eq!(
        driver.answer(&Id::Number(9), &json!("decline")).unwrap(),
        Progress::Running
    );
    assert!(driver.take_out()[0].contains("\"decline\""));
}

#[test]
fn typed_forms_validate_the_answer() {
    let schema = json!({
        "type": "object",
        "properties": {
            "name": { "type": "string", "title": "Name", "minLength": 2, "pattern": "^[a-z]+$" },
            "count": { "type": "integer", "minimum": 1, "maximum": 5 },
            "color": { "type": "string", "oneOf": [{ "const": "r", "title": "Red" }, { "const": "g", "title": "Green" }] },
            "tags": { "type": "array", "items": { "anyOf": [{ "const": "a", "title": "A" }, { "const": "b", "title": "B" }] } },
            "ok": { "type": "boolean" }
        },
        "required": ["name", "count"]
    });
    let question = question_from_schema("Pick", &schema).unwrap();
    let by_name: Vec<(&str, FieldKind)> = question
        .fields
        .iter()
        .map(|f| (f.name.as_str(), f.kind))
        .collect();
    assert_eq!(
        by_name,
        vec![
            ("color", FieldKind::Choice),
            ("count", FieldKind::Integer),
            ("name", FieldKind::Text),
            ("ok", FieldKind::Boolean),
            ("tags", FieldKind::Multiple)
        ]
    );
    assert!(validate_answer(&question, &schema, &json!({ "name": "abc", "count": 3 })).is_ok());
    assert!(
        validate_answer(&question, &schema, &json!({ "name": "ABC", "count": 3 })).is_err(),
        "pattern"
    );
    assert!(
        validate_answer(&question, &schema, &json!({ "name": "abc", "count": 2.5 })).is_err(),
        "integer"
    );
    assert!(
        validate_answer(&question, &schema, &json!({ "name": "abc", "count": 9 })).is_err(),
        "maximum"
    );
    assert!(
        validate_answer(&question, &schema, &json!({ "name": "abc" })).is_err(),
        "required"
    );
    assert!(
        validate_answer(
            &question,
            &schema,
            &json!({ "name": "abc", "count": 1, "nope": 1 })
        )
        .is_err(),
        "unknown field"
    );
    assert!(
        validate_answer(
            &question,
            &schema,
            &json!({ "name": "abc", "count": 1, "color": "x" })
        )
        .is_err(),
        "choice"
    );
    assert!(
        validate_answer(
            &question,
            &schema,
            &json!({ "name": "abc", "count": 1, "tags": ["a", "a"] })
        )
        .is_err(),
        "duplicates"
    );
    assert!(
        validate_answer(
            &question,
            &schema,
            &json!({ "name": "abc", "count": 1, "tags": ["a", "b"], "color": "g", "ok": true })
        )
        .is_ok()
    );
    assert!(validate_answer(&question, &schema, &json!("text")).is_err());
    assert!(question_from_schema("x", &json!({ "type": "string" })).is_none());
    assert!(question_from_schema("x", &json!({ "type": "object", "properties": { "a": { "type": "object" } }, "required": [] })).is_none());
}

#[test]
fn driver_validates_typed_answers_before_writing() {
    let mut driver = prompting(false);
    let form = Incoming::parse(
        &json!({ "jsonrpc": "2.0", "id": "f1", "method": "elicitation/create", "params": { "mode": "form", "message": "Which?", "requestedSchema": { "type": "object", "properties": { "n": { "type": "integer" } }, "required": ["n"] } } }).to_string(),
    )
    .unwrap();
    assert!(matches!(
        driver.on_frame(form).unwrap(),
        Progress::Interrupted(_)
    ));
    let error = driver
        .answer(&Id::Text("f1".into()), &json!({ "n": "three" }))
        .unwrap_err();
    assert!(matches!(error, scode_acp::turn::TurnError::Parse(_)));
    assert!(
        driver
            .answer(&Id::Text("f1".into()), &json!({ "n": 3 }))
            .is_ok()
    );
    let out = driver.take_out();
    assert!(
        out[0].contains("\"accept\"") && out[0].contains("\"n\":3"),
        "{}",
        out[0]
    );
}

#[test]
fn spec_env_is_base_then_own() {
    let spec = AgentSpec {
        command: "a".into(),
        args: vec![],
        env: vec![("X".into(), "1".into())],
    };
    assert_eq!(
        spec.env(&[("PATH".into(), "/bin".into())]),
        vec![("PATH".into(), "/bin".into()), ("X".into(), "1".into())]
    );
}
