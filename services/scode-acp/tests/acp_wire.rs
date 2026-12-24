//! ACP wire types round-trip against hand-written official-schema JSON
//! (`agent-client-protocol-schema` v1: `InitializeResponse`, `SessionNotification`,
//! `RequestPermissionRequest`), the strict envelope and the `<think>` splitter.

use serde_json::{Value, json};

use scode_acp::wire::{
    AgentCapabilities, ClientRequest, ElicitRequest, Id, Incoming, InitializeResult, OPEN_SESSION,
    PermissionOption, SessionUpdate, ThinkStreamFilter, ToolCallUpdate,
};

const INITIALIZE_RESULT: &str = r#"{
  "protocolVersion": 1,
  "agentCapabilities": {
    "loadSession": true,
    "promptCapabilities": { "image": true, "audio": false, "embeddedContext": true },
    "mcpCapabilities": { "http": true, "sse": true },
    "sessionCapabilities": { "list": {}, "resume": {} }
  },
  "authMethods": [],
  "agentInfo": { "name": "claude-code-acp", "version": "1.0.0" }
}"#;

const SESSION_UPDATE: &str = r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"9d3f2e8c-1c4a-4b2e-9f7a-2f6f7e5a3b1c","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Hello "}}}}"#;
const SESSION_UPDATE_TOOL_CALL: &str = r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"9d3f2e8c-1c4a-4b2e-9f7a-2f6f7e5a3b1c","update":{"sessionUpdate":"tool_call","toolCallId":"call_1","title":"Reading README.md","kind":"read","status":"pending","locations":[{"path":"README.md"}],"rawInput":{"path":"README.md"}}}}"#;
const SESSION_UPDATE_PLAN: &str = r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"plan_update","entries":[{"content":"Add tests","priority":"high","status":"pending"}]}}}"#;

const REQUEST_PERMISSION: &str = r#"{"jsonrpc":"2.0","id":"perm-1","method":"session/request_permission","params":{"sessionId":"9d3f2e8c-1c4a-4b2e-9f7a-2f6f7e5a3b1c","toolCall":{"toolCallId":"call_2","title":"Writing README.md","kind":"edit","status":"pending","locations":[{"path":"README.md"}]},"options":[{"optionId":"allow","name":"Allow","kind":"allow_once"},{"optionId":"reject","name":"Reject","kind":"reject_once"}]}}"#;

const ELICIT: &str = r#"{"jsonrpc":"2.0","id":"elicit-1","method":"elicitation/create","params":{"mode":"form","sessionId":"s","message":"Which file?","requestedSchema":{"type":"object","properties":{"name":{"type":"string","title":"Name"}},"required":["name"]}}}"#;

#[test]
fn initialize_result_round_trips_against_the_official_shape() {
    let value: Value = serde_json::from_str(INITIALIZE_RESULT).unwrap();
    let typed: InitializeResult = InitializeResult::parse(value.clone()).unwrap();
    assert_eq!(typed.protocol_version, 1);
    assert!(typed.agent_capabilities.can_load(), "loadSession: true");
    assert_eq!(typed.agent_info.as_ref().unwrap().name, "claude-code-acp");
    let round: Value = serde_json::to_value(&typed).unwrap();
    assert_eq!(round["protocolVersion"], 1);
    assert_eq!(round["agentCapabilities"]["loadSession"], true);
    assert_eq!(
        round["agentCapabilities"]["sessionCapabilities"]["load"],
        json!(null),
        "only `load` is read; the catalog replies with the raw object"
    );
}

#[test]
fn session_capabilities_load_alone_enables_resume() {
    let caps: AgentCapabilities =
        serde_json::from_value(json!({ "sessionCapabilities": { "load": {} } })).unwrap();
    assert!(caps.can_load());
    let none: AgentCapabilities = serde_json::from_value(json!({ "loadSession": false })).unwrap();
    assert!(!none.can_load());
    let empty = AgentCapabilities::default();
    assert!(!empty.can_load());
}

#[test]
fn initialize_request_is_official_initialize_request() {
    let line = ClientRequest::initialize().to_line(scode_acp::wire::INITIALIZE);
    let frame: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(frame["jsonrpc"], "2.0");
    assert_eq!(frame["id"], 1);
    assert_eq!(frame["method"], "initialize");
    assert_eq!(frame["params"]["protocolVersion"], 1);
    assert_eq!(
        frame["params"]["clientCapabilities"]["elicitation"]["form"],
        json!({})
    );
    let open: Value =
        serde_json::from_str(&ClientRequest::open("/ws").to_line(OPEN_SESSION)).unwrap();
    assert_eq!(open["method"], "session/new");
    assert_eq!(open["params"]["cwd"], "/ws");
    assert_eq!(open["params"]["mcpServers"], json!([]));
    let load: Value =
        serde_json::from_str(&ClientRequest::load("s1", "/ws").to_line(OPEN_SESSION)).unwrap();
    assert_eq!(load["method"], "session/load");
    assert_eq!(load["params"]["sessionId"], "s1");
    let prompt: Value = serde_json::from_str(
        &ClientRequest::prompt("s1", "hi").to_line(scode_acp::wire::FIRST_PROMPT),
    )
    .unwrap();
    assert_eq!(prompt["method"], "session/prompt");
    assert_eq!(
        prompt["params"]["prompt"],
        json!([{ "type": "text", "text": "hi" }])
    );
}

#[test]
fn session_update_notification_parses_every_official_shape() {
    match Incoming::parse(SESSION_UPDATE).unwrap() {
        Incoming::Update(SessionUpdate::AgentMessageChunk { content }) => {
            assert_eq!(content.text.as_deref(), Some("Hello "));
        }
        other => panic!("{other:?}"),
    }
    match Incoming::parse(SESSION_UPDATE_TOOL_CALL).unwrap() {
        Incoming::Update(SessionUpdate::ToolCall(update)) => {
            assert_eq!(update.tool_call_id.as_deref(), Some("call_1"));
            assert_eq!(update.kind.as_deref(), Some("read"));
            assert_eq!(update.locations[0].path.as_deref(), Some("README.md"));
            assert_eq!(update.raw_input.as_ref().unwrap()["path"], "README.md");
        }
        other => panic!("{other:?}"),
    }
    match Incoming::parse(SESSION_UPDATE_PLAN).unwrap() {
        Incoming::Update(SessionUpdate::PlanUpdate(value)) => {
            assert_eq!(value["entries"][0]["content"], "Add tests");
        }
        other => panic!("{other:?}"),
    }
    let unknown = r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"quota_update","used":3}}}"#;
    assert!(matches!(
        Incoming::parse(unknown),
        Ok(Incoming::Update(SessionUpdate::Other(_)))
    ));
}

#[test]
fn request_permission_request_parses_with_the_agents_option_ids() {
    match Incoming::parse(REQUEST_PERMISSION).unwrap() {
        Incoming::Permission(id, request) => {
            assert_eq!(id, Id::Text("perm-1".into()));
            assert_eq!(request.tool_name(), None);
            assert_eq!(request.tool_kind(), Some("edit"));
            assert_eq!(request.target(), Some("README.md"));
            assert_eq!(request.option_of_kind("allow_once"), Some("allow"));
            assert_eq!(request.option_of_kind("reject_once"), Some("reject"));
            assert_eq!(
                serde_json::to_value(&request.options).unwrap(),
                json!([{ "optionId": "allow", "name": "Allow", "kind": "allow_once" },
                       { "optionId": "reject", "name": "Reject", "kind": "reject_once" }])
            );
        }
        other => panic!("{other:?}"),
    }
    let legacy = r#"{"jsonrpc":"2.0","id":7,"method":"session/request_permission","params":{"toolName":"Write","path":"src/x.rs","options":[{"kind":"allow_once","optionId":"yes"}]}}"#;
    match Incoming::parse(legacy).unwrap() {
        Incoming::Permission(Id::Number(7), request) => {
            assert_eq!(request.tool_name(), Some("Write"));
            assert_eq!(request.target(), Some("src/x.rs"));
            assert_eq!(
                request.options,
                vec![PermissionOption {
                    option_id: "yes".into(),
                    name: None,
                    kind: Some("allow_once".into())
                }]
            );
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn elicitation_request_parses_form_and_approval() {
    match Incoming::parse(ELICIT).unwrap() {
        Incoming::Question(id, request) => {
            assert_eq!(id, Id::Text("elicit-1".into()));
            assert_eq!(request.mode.as_deref(), Some("form"));
            assert_eq!(request.message, "Which file?");
            assert_eq!(
                request.requested_schema.unwrap()["required"],
                json!(["name"])
            );
        }
        other => panic!("{other:?}"),
    }
    let approval = r#"{"jsonrpc":"2.0","id":1,"method":"elicitation/create","params":{"mode":"approval","message":"Run the command?"}}"#;
    match Incoming::parse(approval).unwrap() {
        Incoming::Question(
            _,
            ElicitRequest {
                mode,
                message,
                requested_schema,
            },
        ) => {
            assert_eq!(mode.as_deref(), Some("approval"));
            assert_eq!(message, "Run the command?");
            assert!(requested_schema.is_none());
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn envelope_is_strict_jsonrpc_2() {
    let bad_version = REQUEST_PERMISSION.replace("\"2.0\"", "\"1.1\"");
    assert!(
        Incoming::parse(&bad_version)
            .unwrap_err()
            .contains("JSON-RPC version")
    );
    let missing_version = r#"{"id":1,"method":"session/request_permission","params":{}}"#;
    assert!(Incoming::parse(missing_version).is_err());
    assert!(Incoming::parse("not json").is_err());
    assert!(Incoming::parse("{}").is_err());
    assert!(Incoming::parse("[1,2]").is_err());
    let both = r#"{"jsonrpc":"2.0","id":1,"result":{},"error":{"code":1}}"#;
    assert!(Incoming::parse(both).is_err());
    let no_id = r#"{"jsonrpc":"2.0","method":"session/request_permission","params":{}}"#;
    assert!(
        Incoming::parse(no_id)
            .unwrap_err()
            .contains("omitted its id")
    );
}

#[test]
fn unknown_methods_parse_as_request_or_notification() {
    let unknown = r#"{"jsonrpc":"2.0","id":1,"method":"fs/read_text_file","params":{"path":"x"}}"#;
    assert_eq!(
        Incoming::parse(unknown),
        Ok(Incoming::UnknownRequest(
            Id::Number(1),
            "fs/read_text_file".into()
        ))
    );
    let unknown_notification = r#"{"jsonrpc":"2.0","method":"session/steer","params":{}}"#;
    assert_eq!(
        Incoming::parse(unknown_notification),
        Ok(Incoming::UnknownNotification("session/steer".into()))
    );
    assert!(
        Incoming::parse(r#"{"jsonrpc":"1.0","id":1,"method":"x"}"#).is_err(),
        "the envelope stays strict"
    );
}

#[test]
fn replies_parse_and_errors_carry_the_agent_message() {
    match Incoming::parse(r#"{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}"#).unwrap()
    {
        Incoming::Reply(Id::Number(3), Ok(result)) => assert_eq!(result["stopReason"], "end_turn"),
        other => panic!("{other:?}"),
    }
    match Incoming::parse(r#"{"jsonrpc":"2.0","id":3,"error":{"code":-32000,"message":"boom"}}"#)
        .unwrap()
    {
        Incoming::Reply(Id::Number(3), Err(error)) => assert_eq!(error["message"], "boom"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn tool_call_update_defaults_missing_fields() {
    let update: ToolCallUpdate =
        serde_json::from_value(json!({ "toolCallId": "c", "status": "completed" })).unwrap();
    assert_eq!(update.status.as_deref(), Some("completed"));
    assert!(update.locations.is_empty());
    assert!(update.name.is_none());
}

#[test]
fn think_stream_filter_splits_chunks_and_holds_partial_tags() {
    let mut filter = ThinkStreamFilter::default();
    assert_eq!(
        filter.push("<think>plan"),
        (String::new(), "plan".to_owned())
    );
    assert_eq!(
        filter.push("ning</think>Answer"),
        ("Answer".to_owned(), "ning".to_owned())
    );
    assert_eq!(
        filter.push("tail <thi"),
        ("tail ".to_owned(), String::new())
    );
    assert_eq!(
        filter.push("nk>hidden"),
        (String::new(), "hidden".to_owned())
    );
    assert_eq!(filter.flush(), "");
    let mut filter = ThinkStreamFilter::default();
    assert_eq!(
        filter.push("dangling <b>"),
        ("dangling <b>".to_owned(), String::new())
    );
}

#[test]
fn redact_secrets_covers_the_lane_prefixes() {
    use scode_acp::wire::redact_secrets;
    assert_eq!(
        redact_secrets("token ghp_0123456789abcdef end"),
        "token [REDACTED] end"
    );
    assert_eq!(redact_secrets("key sk-abcdefghijkl\n"), "key [REDACTED]\n");
    assert_eq!(redact_secrets("AIzaSyA1234567890 okay"), "[REDACTED] okay");
    assert_eq!(redact_secrets("xoxb-123456789-123"), "[REDACTED]");
    assert_eq!(redact_secrets("sk-short fal_"), "sk-short fal_");
    assert_eq!(redact_secrets("plain text"), "plain text");
}
