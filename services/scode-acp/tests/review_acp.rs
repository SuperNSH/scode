//! Review F: ACP wire envelope strictness, permission screen lexical gaps, elicitation
//! validation, events budget, redaction coverage, tool-name classification.

mod common;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use common::*;
use scode_acp::permission::{self, Decision};
use scode_acp::turn::{Progress, TurnDriver};
use scode_acp::wire::{Chunk, Id, Incoming, SessionUpdate, ToolCallUpdate};
use scode_proto::ErrorCode;
use scode_service::ipc::Op;
use scode_service::supervisor::Supervisor;
use serde_json::json;

fn roots() -> Vec<PathBuf> {
    vec![PathBuf::from("/ws/proj")]
}

fn screen(name: Option<&str>, kind: Option<&str>, target: Option<&str>) -> Decision {
    permission::evaluate(name, kind, target, false, &roots()).0
}

#[test]
fn f01_envelope_is_strict() {
    let parse = |line: &str| Incoming::parse(line).map(|_| ()).map_err(|e| e);
    assert!(
        parse(r#"{"jsonrpc":"2.0","id":1,"result":{},"error":{"code":1}}"#).is_err(),
        "both result and error"
    );
    assert!(
        parse(r#"{"jsonrpc":"2.0","id":1,"result":null,"error":{"code":1}}"#).is_err(),
        "result null + error"
    );
    assert!(
        parse(r#"{"jsonrpc":"2.0","id":1,"method":"x"}"#).is_err(),
        "unknown method"
    );
    assert!(
        parse(r#"{"jsonrpc":"2.0","method":"session/request_permission","params":{"options":[]}}"#)
            .is_err(),
        "request without id"
    );
    assert!(
        parse(r#"{"jsonrpc":"2.0","id":1,"method":"session/update","params":{}}"#).is_err(),
        "update with id"
    );
    assert!(parse(r#"{"id":1,"result":{}}"#).is_err(), "no jsonrpc");
    assert!(
        parse(r#"{"jsonrpc":"1.0","id":1,"result":{}}"#).is_err(),
        "jsonrpc 1.0"
    );
    assert!(
        parse(r#"{"jsonrpc":"2.0","id":18446744073709551615,"result":{}}"#).is_err(),
        "id > i64::MAX"
    );
    assert!(
        parse(r#"{"jsonrpc":"2.0","id":1.5,"result":{}}"#).is_err(),
        "fractional id"
    );
    assert!(
        parse(r#"{"jsonrpc":"2.0","id":null,"result":{}}"#).is_err(),
        "null id"
    );
    assert!(
        parse(r#"{"jsonrpc":"2.0","id":9223372036854775807,"result":{}}"#).is_ok(),
        "i64::MAX id"
    );
    assert!(
        parse(r#"{"jsonrpc":"2.0","id":"${\"a\":[[[[[],"result":{}}"#).is_err(),
        "broken json"
    );
    assert!(
        parse(&format!(
            r#"{{"jsonrpc":"2.0","id":"{}","result":{{}}}}"#,
            "x".repeat(1 << 20)
        ))
        .is_ok(),
        "1 MiB string id parses without panic"
    );
    assert!(
        parse(r#"{"jsonrpc":"2.0","id":1,"method":"session/request_permission","params":"x"}"#)
            .is_err(),
        "params not an object"
    );
    let from_array = Incoming::parse(
        r#"{"jsonrpc":"2.0","id":1,"method":"session/request_permission","params":[]}"#,
    )
    .unwrap();
    assert!(
        matches!(from_array, Incoming::Permission(_, request) if request.tool_name().is_none() && request.options.is_empty()),
        "documented: an all-default struct deserialises from an empty array and becomes an Ask"
    );
    let schema_not_object = Incoming::parse(r#"{"jsonrpc":"2.0","id":1,"method":"elicitation/create","params":{"message":"m","requestedSchema":5}}"#).unwrap();
    assert!(
        matches!(schema_not_object, Incoming::Question(_, request) if request.requested_schema == Some(serde_json::json!(5))),
        "documented: a non-object requestedSchema parses and is declined later by question_from_schema"
    );
    let deep = format!(
        r#"{{"jsonrpc":"2.0","id":1,"result":{}{},"x":1}}"#,
        "[".repeat(200),
        "]".repeat(200)
    );
    assert!(
        parse(&deep).is_err(),
        "nesting past serde_json's limit is an error, not a crash"
    );
    let ok = Incoming::parse(r#"{"jsonrpc":"2.0","id":"1","result":{"a":1}}"#).unwrap();
    assert!(matches!(ok, Incoming::Reply(Id::Text(_), Ok(_))));
}

#[test]
fn f02_permission_screen_holds_for_the_documented_cases() {
    assert_eq!(
        screen(Some("read_file"), None, Some("src/lib.rs")),
        Decision::Allow
    );
    assert_eq!(
        screen(Some("edit"), None, Some("src/lib.rs")),
        Decision::Ask
    );
    assert_eq!(
        screen(Some("read_file"), None, Some("src/../lib.rs")),
        Decision::Allow,
        "`..` folding inside the root"
    );
    assert_eq!(
        screen(Some("read_file"), None, Some("src/../../x")),
        Decision::Deny
    );
    assert_eq!(
        screen(Some("read_file"), None, Some("/ws/proj/src/lib.rs")),
        Decision::Allow,
        "absolute inside root"
    );
    assert_eq!(
        screen(Some("read_file"), None, Some("/etc/passwd")),
        Decision::Deny
    );
    assert_eq!(
        screen(Some("read_file"), None, Some("/ws/proj-evil/x")),
        Decision::Deny,
        "sibling prefix is not inside"
    );
    assert_eq!(screen(Some("read_file"), None, Some("~/x")), Decision::Deny);
    assert_eq!(
        screen(Some("read_file"), None, Some("C:\\x")),
        Decision::Deny
    );
    assert_eq!(
        screen(Some("read_file"), None, Some("c:/x")),
        Decision::Deny
    );
    assert_eq!(
        screen(Some("read_file"), None, Some("file:///etc/passwd")),
        Decision::Deny
    );
    assert_eq!(
        screen(Some("read_file"), None, Some("\\\\host\\share")),
        Decision::Deny
    );
    assert_eq!(screen(Some("find ~ -name x"), None, None), Decision::Deny);
    assert_eq!(screen(Some("edit"), None, None), Decision::Ask);
    assert_eq!(screen(Some("edit"), None, None), Decision::Ask);
    assert_eq!(
        permission::evaluate(Some("edit"), None, Some("src/x"), true, &roots()).0,
        Decision::Allow
    );
    assert_eq!(
        permission::evaluate(Some("edit"), None, Some("../x"), true, &roots()).0,
        Decision::Deny
    );
}

#[test]
#[ignore = "F10: a file:// URL with a host part is treated as a relative path inside the root and auto-allowed"]
fn f03_f10_file_url_with_host_is_auto_allowed_for_read_only_tools() {
    let decision = screen(Some("read_file"), None, Some("file://localhost/etc/passwd"));
    eprintln!(
        "f03: read_file file://localhost/etc/passwd → {decision:?} ({})",
        permission::evaluate(
            Some("read_file"),
            None,
            Some("file://localhost/etc/passwd"),
            false,
            &roots()
        )
        .1
    );
    assert_eq!(decision, Decision::Deny);
}

#[test]
#[ignore = "F11 (low): a read-only tool name wins over a toolCall.kind that says edit/delete/execute"]
fn f04_f11_kind_edit_with_read_only_name_is_auto_allowed() {
    let (decision, reason) = permission::evaluate(
        Some("read_file"),
        Some("edit"),
        Some("src/x"),
        false,
        &roots(),
    );
    eprintln!("f04: name read_file + kind edit → {decision:?} ({reason})");
    assert_eq!(decision, Decision::Ask);
}

#[test]
#[ignore = "F12 (low): percent-encoded `..` resolves lexically inside the root"]
fn f05_f12_percent_encoded_dotdot_is_auto_allowed() {
    let decision = screen(Some("read_file"), None, Some("file://%2e%2e/etc/passwd"));
    eprintln!("f05: read_file file://%2e%2e/etc/passwd → {decision:?}");
    assert_eq!(decision, Decision::Deny);
}

#[test]
fn f06_tool_names_and_kinds() {
    assert!(permission::is_read_only_tool(
        Some("mcp__server__read_file"),
        None
    ));
    assert!(!permission::is_read_only_tool(
        Some("mcp__server__write_file"),
        None
    ));
    assert!(!permission::is_read_only_tool(
        Some("mcp__read_file__x"),
        None
    ));
    assert!(permission::is_read_only_tool(Some("Read(src/x)"), None));
    assert!(permission::is_read_only_tool(Some("cat"), None));
    assert!(permission::is_read_only_tool(Some("ls"), None));
    assert!(permission::is_read_only_tool(None, Some("read")));
    assert!(permission::is_read_only_tool(None, Some("search")));
    assert!(permission::is_read_only_tool(None, Some("think")));
    assert!(!permission::is_read_only_tool(None, Some("execute")));
    assert!(!permission::is_read_only_tool(None, Some("edit")));
    assert!(!permission::is_read_only_tool(None, Some("fetch")));
    assert!(!permission::is_read_only_tool(None, None));
    assert!(
        permission::is_read_only_tool(Some("write_file:read_file"), None),
        "documented: the suffix after a `:` delimiter is taken as the bare name"
    );
    assert_eq!(
        screen(Some("cat ~/.ssh/id_rsa"), None, None),
        Decision::Allow,
        "documented: no target, read-only head word"
    );
    assert_eq!(screen(Some("cat /etc/shadow"), None, None), Decision::Allow);
    assert_eq!(
        screen(Some("execute"), Some("read"), None),
        Decision::Allow,
        "documented: kind alone allows"
    );
}

#[test]
fn f07_elicitation_validation_paths() {
    let schema = serde_json::json!({
        "type": "object",
        "properties": {
            "name": {"type": "string", "minLength": 2, "maxLength": 4, "pattern": "^[a-z]+$"},
            "age": {"type": "integer", "minimum": 1, "maximum": 130},
            "ratio": {"type": "number", "minimum": 0, "maximum": 1},
            "ok": {"type": "boolean"},
            "pick": {"type": "string", "enum": ["a", "b"]},
            "one": {"type": "string", "oneOf": [{"const": "x", "title": "X"}, {"const": "y", "title": "Y"}]},
            "many": {"type": "array", "items": {"anyOf": [{"const": "p", "title": "P"}, {"const": "q", "title": "Q"}]}, "minItems": 1, "maxItems": 2}
        },
        "required": ["name", "age"]
    });
    let question = permission::question_from_schema("q", &schema).unwrap();
    assert_eq!(question.fields.len(), 7);
    let good = serde_json::json!({"name": "abc", "age": 40, "ratio": 0.5, "ok": true, "pick": "a", "one": "y", "many": ["p"]});
    assert!(permission::validate_answer(&question, &schema, &good).is_ok());
    let bad = |value: serde_json::Value| {
        permission::validate_answer(&question, &schema, &value).unwrap_err()
    };
    assert!(bad(serde_json::json!({"age": 40})).contains("name"));
    assert!(
        bad(serde_json::json!({"name": "a", "age": 40})).contains("name"),
        "minLength"
    );
    assert!(
        bad(serde_json::json!({"name": "abcde", "age": 40})).contains("name"),
        "maxLength"
    );
    assert!(
        bad(serde_json::json!({"name": "ABC", "age": 40})).contains("name"),
        "pattern"
    );
    assert!(
        bad(serde_json::json!({"name": "ab", "age": 0})).contains("age"),
        "minimum"
    );
    assert!(
        bad(serde_json::json!({"name": "ab", "age": 131})).contains("age"),
        "maximum"
    );
    assert!(
        bad(serde_json::json!({"name": "ab", "age": 2.5})).contains("age"),
        "integer"
    );
    assert!(
        bad(serde_json::json!({"name": "ab", "age": 1, "pick": "z"})).contains("pick"),
        "enum"
    );
    assert!(
        bad(serde_json::json!({"name": "ab", "age": 1, "one": "z"})).contains("one"),
        "oneOf"
    );
    assert!(
        bad(serde_json::json!({"name": "ab", "age": 1, "many": ["p", "p"]})).contains("many"),
        "unique"
    );
    assert!(
        bad(serde_json::json!({"name": "ab", "age": 1, "many": []})).contains("many"),
        "minItems"
    );
    assert!(bad(serde_json::json!({"name": "ab", "age": 1, "extra": 1})).contains("unknown"));
    assert!(permission::validate_answer(&question, &schema, &serde_json::json!("x")).is_err());
    let extra_required = serde_json::json!({"type": "object", "properties": {"a": {"type": "string"}}, "required": ["a", "ghost"]});
    assert!(
        permission::question_from_schema("q", &extra_required).is_none(),
        "required names a missing property → declined"
    );
    let nested = serde_json::json!({"type": "object", "properties": {"a": {"type": "object", "properties": {"b": {"type": "string"}}}}});
    assert!(
        permission::question_from_schema("q", &nested).is_none(),
        "nested objects → declined"
    );
    let string_bounds = serde_json::json!({"type": "object", "properties": {"a": {"type": "string", "minimum": 5, "maximum": 2}}});
    let question = permission::question_from_schema("q", &string_bounds).unwrap();
    assert!(
        permission::validate_answer(&question, &string_bounds, &serde_json::json!({"a": "x"}))
            .is_ok(),
        "minimum/maximum on strings are not length bounds (JSON Schema) and are ignored"
    );
    let any_of = serde_json::json!({"type": "object", "properties": {"a": {"type": "string", "anyOf": [{"const": "x", "title": "X"}]}}});
    let question = permission::question_from_schema("q", &any_of).unwrap();
    assert_eq!(
        question.fields[0].kind,
        permission::FieldKind::Text,
        "documented: string anyOf is downgraded to free text"
    );
    assert!(
        permission::validate_answer(&question, &any_of, &serde_json::json!({"a": "anything"}))
            .is_ok()
    );
    let not_object = serde_json::json!({"type": "string"});
    assert!(permission::question_from_schema("q", &not_object).is_none());
    assert!(permission::question_from_schema("q", &serde_json::Value::Null).is_none());
}

#[test]
#[ignore = "F13: tool_call/plan/usage event `data` leaves the service unredacted (only `text` is redacted)"]
fn f08_f13_tool_call_title_is_not_redacted() {
    let mut driver = TurnDriver::new(std::path::Path::new("/ws/proj"), None, false, "hi");
    driver.start();
    assert!(driver.take_out().len() == 1);
    assert!(
        driver
            .on_frame(Incoming::Reply(
                Id::Number(1),
                Ok(serde_json::json!({"protocolVersion": 1}))
            ))
            .is_ok()
    );
    assert!(
        driver
            .on_frame(Incoming::Reply(
                Id::Number(2),
                Ok(serde_json::json!({"sessionId": "s"}))
            ))
            .is_ok()
    );
    assert!(driver.take_out().len() == 2);
    let call = ToolCallUpdate {
        title: Some("reading sk-abcdefghijkl token".into()),
        path: Some("/ws/proj/ghp_abcdefghijklmnop".into()),
        ..ToolCallUpdate::default()
    };
    assert!(
        driver
            .on_frame(Incoming::Update(SessionUpdate::ToolCall(call)))
            .is_ok()
    );
    assert!(
        driver
            .on_frame(Incoming::Update(SessionUpdate::PlanUpdate(
                serde_json::json!({"entries": [{"content": "sk-abcdefghijkl"}]})
            )))
            .is_ok()
    );
    let events = driver.take_events();
    let serialized = serde_json::to_string(&events).unwrap();
    eprintln!("f08: events = {serialized}");
    assert!(
        !serialized.contains("sk-abcdefghijkl") && !serialized.contains("ghp_abcdefghijklmnop"),
        "secrets in event data"
    );
}

#[test]
#[ignore = "F14 (low): event text is truncated to 16 KiB before redaction, so a secret cut at the boundary leaks its prefix"]
fn f09_f14_truncation_before_redaction_leaks_a_secret_prefix() {
    let mut driver = TurnDriver::new(std::path::Path::new("/ws/proj"), None, false, "hi");
    driver.start();
    assert!(
        driver
            .on_frame(Incoming::Reply(
                Id::Number(1),
                Ok(serde_json::json!({"protocolVersion": 1}))
            ))
            .is_ok()
    );
    assert!(
        driver
            .on_frame(Incoming::Reply(
                Id::Number(2),
                Ok(serde_json::json!({"sessionId": "s"}))
            ))
            .is_ok()
    );
    let text = format!(
        "{} sk-abcdefghijklmnop",
        "y".repeat(scode_acp::turn::MAX_EVENT_TEXT - 8)
    );
    assert!(
        driver
            .on_frame(Incoming::Update(SessionUpdate::AgentMessageChunk {
                content: Chunk { text: Some(text) }
            }))
            .is_ok()
    );
    let events = driver.take_events();
    let text = &events[0].text;
    eprintln!(
        "f09: tail of the event text = {:?} (len {})",
        &text[text.len() - 24..],
        text.len()
    );
    assert!(
        !text.contains("sk-"),
        "secret prefix leaked after truncation"
    );
}

fn scratch_review(tag: &str) -> tempfile::TempDir {
    use std::os::unix::fs::PermissionsExt;
    let dir = common::scratch(tag);
    let agent = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/review_pyagent.py");
    std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::os::unix::fs::symlink(agent, dir.path().join("review-agent.py")).unwrap();
    dir
}

#[test]
#[ignore = "F15: one event larger than the 56 KiB reply budget is never delivered and `next` never advances (paging stalls)"]
fn f10_f15_oversized_event_stalls_paging_and_hides_later_events() {
    let dir = scratch_review("bigplan");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor).unwrap();
    let opened = req(
        &supervisor,
        &handle,
        Op::Open,
        json!({
            "root": root(&dir), "trusted": true, "autoApprove": false,
            "agent": {"command": dir.path().join("review-agent.py"), "args": ["bigplan"]}
        }),
    )
    .unwrap();
    assert!(ok(&opened)["receipt"].is_object());
    let reply = ok(&req(
        &supervisor,
        &handle,
        custom("prompt"),
        json!({"text": "go"}),
    )
    .unwrap());
    eprintln!(
        "f10: prompt reply status={} events={} next={:?} dropped={}",
        reply["status"],
        reply["events"].as_array().map(Vec::len).unwrap_or(0),
        reply["next"],
        reply["dropped"]
    );
    let mut seen = 0;
    let mut cursor = reply["next"].as_u64();
    for _ in 0..5 {
        let Some(at) = cursor else { break };
        let page = ok(&req(
            &supervisor,
            &handle,
            custom("events"),
            json!({"cursor": at}),
        )
        .unwrap());
        eprintln!(
            "f10: events cursor={at} → {} events, next={:?}",
            page["events"].as_array().map(Vec::len).unwrap_or(0),
            page["next"]
        );
        seen += page["events"].as_array().map(Vec::len).unwrap_or(0);
        cursor = page["next"].as_u64();
    }
    let events = ok(&req(&supervisor, &handle, custom("events"), json!({"cursor": 0})).unwrap());
    let kinds: Vec<&str> = events["events"]
        .as_array()
        .map(|a| a.iter().map(|e| e["kind"].as_str().unwrap_or("")).collect())
        .unwrap_or_default();
    eprintln!("f10: cursor 0 page kinds {kinds:?}; total events seen over 5 pages {seen}");
    let _ = req(&supervisor, &handle, Op::Close, json!({}));
    assert!(
        kinds.contains(&"tool_call") && kinds.contains(&"agent_message"),
        "later events unreachable behind the oversized one"
    );
}

#[test]
fn f11_agent_message_text_is_capped_at_16_kib() {
    let dir = scratch_review("bigtext");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor).unwrap();
    req(
        &supervisor,
        &handle,
        Op::Open,
        json!({
            "root": root(&dir), "trusted": true, "autoApprove": false,
            "agent": {"command": dir.path().join("review-agent.py"), "args": ["bigtext"]}
        }),
    )
    .unwrap();
    let reply = ok(&req(
        &supervisor,
        &handle,
        custom("prompt"),
        json!({"text": "go"}),
    )
    .unwrap());
    let mut all = Vec::new();
    all.extend(reply["events"].as_array().cloned().unwrap_or_default());
    let mut cursor = reply["next"].as_u64();
    while let Some(at) = cursor {
        let page = ok(&req(
            &supervisor,
            &handle,
            custom("events"),
            json!({"cursor": at}),
        )
        .unwrap());
        all.extend(page["events"].as_array().cloned().unwrap_or_default());
        let next = page["next"].as_u64();
        if next == Some(at) {
            eprintln!("f11: cursor {at} does not advance (oversized event, see F15); stopping");
            break;
        }
        cursor = next;
    }
    let texts: Vec<usize> = all
        .iter()
        .filter(|e| e["kind"] == "agent_message")
        .map(|e| e["text"].as_str().map(str::len).unwrap_or(0))
        .collect();
    eprintln!(
        "f11: events {} agent_message text lens {texts:?}",
        all.len()
    );
    let _ = req(&supervisor, &handle, Op::Close, json!({}));
    assert!(
        texts.iter().any(|len| *len <= 16 * 1024 + 3),
        "60 KiB chunk not capped"
    );
}

#[test]
fn f12_line_reader_refuses_lines_over_one_mib_without_a_thread() {
    use scode_acp::turn::LineReader;
    let mut child = std::process::Command::new("/bin/sh")
        .args(["-c", "head -c 1048580 /dev/zero | tr '\\0' a; sleep 5"])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let mut reader = LineReader::new(stdout, None);
    let started = Instant::now();
    let result = reader.read_line(Instant::now() + Duration::from_secs(3));
    let _ = child.kill();
    let _ = child.wait();
    eprintln!(
        "f12: 1 MiB + 4 B line → {result:?} in {:?}",
        started.elapsed()
    );
    assert!(
        matches!(result, Err(ref e) if e.kind() == std::io::ErrorKind::InvalidData),
        "{result:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[test]
fn f13_turn_driver_rejects_out_of_order_and_double_interrupts() {
    let mut driver = TurnDriver::new(std::path::Path::new("/ws/proj"), None, false, "hi");
    driver.start();
    assert!(
        driver
            .on_frame(Incoming::Reply(Id::Number(2), Ok(serde_json::json!({}))))
            .is_err(),
        "session reply before initialize"
    );
    assert!(
        driver
            .on_frame(Incoming::Reply(
                Id::Number(1),
                Err(serde_json::json!({"message": "no sk-abcdefghijkl"}))
            ))
            .is_err()
    );
    let mut driver = TurnDriver::new(std::path::Path::new("/ws/proj"), None, false, "hi");
    driver.start();
    driver
        .on_frame(Incoming::Reply(
            Id::Number(1),
            Ok(serde_json::json!({"protocolVersion": 2})),
        ))
        .unwrap_err();
    let mut driver = TurnDriver::new(std::path::Path::new("/ws/proj"), None, false, "hi");
    driver.start();
    assert!(
        driver
            .on_frame(Incoming::Reply(
                Id::Number(1),
                Ok(serde_json::json!({"protocolVersion": 1}))
            ))
            .is_ok()
    );
    assert!(
        driver
            .on_frame(Incoming::Reply(
                Id::Number(2),
                Ok(serde_json::json!({"sessionId": ""}))
            ))
            .is_err(),
        "empty session id"
    );
    assert!(matches!(
        driver.on_frame(Incoming::Reply(
            Id::Number(2),
            Ok(serde_json::json!({"sessionId": "s"}))
        )),
        Ok(Progress::Running)
    ));
    let permission = r#"{"jsonrpc":"2.0","id":10,"method":"session/request_permission","params":{"sessionId":"other","toolCall":{"name":"edit","path":"x"},"options":[{"optionId":"allow","kind":"allow_once"}]}}"#;
    assert!(
        driver
            .on_frame(Incoming::parse(permission).unwrap())
            .is_err(),
        "permission for another session"
    );
    let permission = r#"{"jsonrpc":"2.0","id":11,"method":"session/request_permission","params":{"toolCall":{"name":"edit","path":"src/x"},"options":[{"optionId":"allow","kind":"allow_once"}]}}"#;
    assert!(matches!(
        driver.on_frame(Incoming::parse(permission).unwrap()),
        Ok(Progress::Interrupted(_))
    ));
    let question = r#"{"jsonrpc":"2.0","id":12,"method":"elicitation/create","params":{"message":"m","requestedSchema":{"type":"object","properties":{"a":{"type":"string"}}}}}"#;
    assert!(
        driver.on_frame(Incoming::parse(question).unwrap()).is_err(),
        "second concurrent request is a violation"
    );
    assert!(matches!(
        driver.decide(&Id::Number(11), "nope"),
        Err(scode_acp::turn::TurnError::Parse(_))
    ));
    assert!(matches!(
        driver.decide(&Id::Number(11), "allow"),
        Ok(Progress::Running)
    ));
    assert!(matches!(
        driver.answer(&Id::Number(11), &serde_json::json!({})),
        Err(scode_acp::turn::TurnError::Cancelled(_))
    ));
    let error: scode_proto::ScodeError = scode_acp::turn::TurnError::Parse("x".into()).into();
    assert_eq!(error.code, ErrorCode::Parse);
}

#[test]
fn f14_frame_after_end_and_other_params_shapes() {
    let mut driver = TurnDriver::new(std::path::Path::new("/ws/proj"), None, false, "hi");
    driver.start();
    driver
        .on_frame(Incoming::Reply(
            Id::Number(1),
            Ok(serde_json::json!({"protocolVersion": 1})),
        ))
        .unwrap();
    driver
        .on_frame(Incoming::Reply(
            Id::Number(2),
            Ok(serde_json::json!({"sessionId": "s"})),
        ))
        .unwrap();
    assert!(matches!(
        driver.on_frame(Incoming::Reply(
            Id::Number(3),
            Ok(serde_json::json!({"stopReason": "end_turn"}))
        )),
        Ok(Progress::Finished(_))
    ));
    assert!(
        driver
            .on_frame(Incoming::Update(SessionUpdate::UsageUpdate(
                serde_json::json!({})
            )))
            .is_err()
    );
    let other =
        Incoming::parse(r#"{"jsonrpc":"2.0","method":"session/update","params":"x"}"#).unwrap();
    assert!(
        matches!(other, Incoming::Update(SessionUpdate::Other(_))),
        "documented: non-object params of a known method become an Other update"
    );
    let non_text = Incoming::parse(
        r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":5}}}"#,
    );
    assert!(non_text.is_err());
    let chunk = Incoming::parse(r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionUpdate":"agent_message_chunk","content":{"type":"image"}}}"#).unwrap();
    assert!(matches!(
        chunk,
        Incoming::Update(SessionUpdate::AgentMessageChunk { .. })
    ));
}
