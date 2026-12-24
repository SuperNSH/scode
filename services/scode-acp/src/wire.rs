//! ACP (Agent Client Protocol) v1 JSON-RPC 2.0 over newline-delimited stdio.
//!
//! Adapted from Lane `ext/core/src/acp_wire.rs` and the `<think>` splitter / `redact_secrets`
//! of `ext/core/src/acp.rs` (Apache-2.0, headers preserved below). Shapes follow the official
//! `agent-client-protocol-schema` v1 (`v1/agent.rs`, `v1/client.rs`, `v1/tool_call.rs`,
//! `v1/elicitation.rs`); `tests/acp_wire.rs` pins three hand-written official examples.
//!
//! Every parse is total: an untrusted agent CLI can only produce `Err(String)`, never a panic.

use std::io::Write;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// JSON-RPC id of the `initialize` request.
pub const INITIALIZE: u64 = 1;
/// JSON-RPC id of the `session/new` / `session/load` request.
pub const OPEN_SESSION: u64 = 2;
/// JSON-RPC id of the `session/prompt` request.
pub const FIRST_PROMPT: u64 = 3;

/// Longest line accepted from an agent (a longer line is a protocol violation).
pub const MAX_LINE: usize = 1024 * 1024;

// SPDX-License-Identifier: Apache-2.0
// Adapted from Lane (references/lane, Apache-2.0): ext/core/src/acp_wire.rs

/// JSON-RPC request/response id.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Id {
    /// Numeric id.
    Number(i64),
    /// String id.
    Text(String),
}

impl std::fmt::Display for Id {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Number(n) => n.fmt(f),
            Self::Text(s) => serde_json::to_string(s)
                .map_err(|_| std::fmt::Error)?
                .fmt(f),
        }
    }
}

impl Id {
    /// The id as the host sees it: a number stays a number, a string stays unquoted.
    #[must_use]
    pub fn wire(&self) -> Value {
        match self {
            Self::Number(n) => Value::from(*n),
            Self::Text(s) => Value::from(s.clone()),
        }
    }

    /// Whether `param` (the host's `requestId`, serialised) names this id.
    #[must_use]
    pub fn matches_param(&self, param: &str) -> bool {
        match self {
            Self::Number(n) => n.to_string() == param,
            Self::Text(s) => s == param,
        }
    }
}

/// One frame read from the agent's stdout.
#[derive(Debug, PartialEq)]
pub enum Incoming {
    /// A response to one of our requests (`Ok(result)` / `Err(error)`).
    Reply(Id, Result<Value, Value>),
    /// `session/update` notification.
    Update(SessionUpdate),
    /// `session/request_permission` request.
    Permission(Id, PermissionRequest),
    /// `elicitation/create` request.
    Question(Id, ElicitRequest),
    /// A request of a method scode does not implement: answered `-32601`.
    UnknownRequest(Id, String),
    /// A notification of a method scode does not know: ignored.
    UnknownNotification(String),
}

/// Client capabilities scode advertises: it answers elicitation forms.
#[derive(Serialize)]
pub struct ClientCapabilities {
    elicitation: Elicitation,
}

#[derive(Serialize)]
struct Elicitation {
    form: Empty,
}

#[derive(Serialize)]
struct Empty {}

/// A request scode sends to the agent.
#[derive(Serialize)]
#[serde(tag = "method", content = "params", rename_all_fields = "camelCase")]
pub enum ClientRequest {
    /// `initialize`.
    #[serde(rename = "initialize")]
    Initialize {
        /// Protocol version (1).
        protocol_version: u8,
        /// Client capabilities.
        client_capabilities: ClientCapabilities,
    },
    /// `session/new`.
    #[serde(rename = "session/new")]
    Open {
        /// Working directory (the trusted workspace root).
        cwd: String,
        /// MCP servers (none; scode does not forward any).
        mcp_servers: Vec<Value>,
    },
    /// `session/load` of the previous session id.
    #[serde(rename = "session/load")]
    Load {
        /// Session to resume.
        session_id: String,
        /// Working directory.
        cwd: String,
        /// MCP servers (none).
        mcp_servers: Vec<Value>,
    },
    /// `session/prompt`.
    #[serde(rename = "session/prompt")]
    Prompt {
        /// Session to prompt.
        session_id: String,
        /// One text block.
        prompt: [Content; 1],
    },
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
/// Content block of a prompt.
pub enum Content {
    /// Text block.
    Text {
        /// The text.
        text: String,
    },
}

impl ClientRequest {
    /// The `initialize` request.
    #[must_use]
    pub const fn initialize() -> Self {
        Self::Initialize {
            protocol_version: 1,
            client_capabilities: ClientCapabilities {
                elicitation: Elicitation { form: Empty {} },
            },
        }
    }

    /// `session/new` in `cwd`.
    #[must_use]
    pub fn open(cwd: &str) -> Self {
        Self::Open {
            cwd: cwd.to_owned(),
            mcp_servers: Vec::new(),
        }
    }

    /// `session/load` of `session_id` in `cwd`.
    #[must_use]
    pub fn load(session_id: &str, cwd: &str) -> Self {
        Self::Load {
            session_id: session_id.to_owned(),
            cwd: cwd.to_owned(),
            mcp_servers: Vec::new(),
        }
    }

    /// `session/prompt` with one text block.
    #[must_use]
    pub fn prompt(session_id: &str, text: &str) -> Self {
        Self::Prompt {
            session_id: session_id.to_owned(),
            prompt: [Content::Text {
                text: text.to_owned(),
            }],
        }
    }

    /// Serialises the JSON-RPC request line (with trailing newline).
    #[must_use]
    pub fn to_line(&self, id: u64) -> String {
        let mut frame = serde_json::to_value(self).unwrap_or(Value::Null);
        if let Some(object) = frame.as_object_mut() {
            object.insert("jsonrpc".into(), json!("2.0"));
            object.insert("id".into(), json!(id));
        }
        let mut line = frame.to_string();
        line.push('\n');
        line
    }
}

/// Serialises a JSON-RPC success response line (with trailing newline).
#[must_use]
pub fn result_line(id: &Id, result: &Value) -> String {
    format!(
        "{}\n",
        json!({ "jsonrpc": "2.0", "id": id, "result": result })
    )
}

/// Serialises a JSON-RPC error response line (with trailing newline).
#[must_use]
pub fn error_line(id: &Id, code: i64, message: &str) -> String {
    format!(
        "{}\n",
        json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
    )
}

/// The `-32601` reply to an [`Incoming::UnknownRequest`].
#[must_use]
pub fn method_not_found_line(id: &Id) -> String {
    error_line(id, METHOD_NOT_FOUND, "method not found")
}

/// Writes one pre-serialised line to the agent's stdin.
pub fn write_line(writer: &mut impl Write, line: &str) -> std::io::Result<()> {
    writer.write_all(line.as_bytes())?;
    writer.flush()
}

#[derive(Deserialize)]
struct Frame {
    jsonrpc: Option<String>,
    method: Option<String>,
    id: Option<Id>,
    #[serde(default, deserialize_with = "present")]
    result: Option<Value>,
    #[serde(default, deserialize_with = "present")]
    error: Option<Value>,
    #[serde(default)]
    params: Value,
}

fn present<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(d).map(Some)
}

/// `null` for a list or table means "none" (agents send `locations: null`, `options: null`).
fn null_default<'de, D: serde::Deserializer<'de>, T: Deserialize<'de> + Default>(
    d: D,
) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

/// JSON-RPC "method not found".
pub const METHOD_NOT_FOUND: i64 = -32601;

impl Incoming {
    /// Parses one stdout line. Strict: the envelope must be JSON-RPC 2.0, requests must carry
    /// an id and responses exactly one of `result`/`error`. A method scode does not know is an
    /// [`Incoming::UnknownRequest`] (carrying an id, to be answered) or an
    /// [`Incoming::UnknownNotification`].
    pub fn parse(line: &str) -> Result<Self, String> {
        let trimmed = line.trim_start();
        if !trimmed.starts_with('{') {
            return Err("ACP frame must be a JSON object".into());
        }
        let frame: Frame =
            serde_json::from_str(trimmed).map_err(|e| format!("invalid ACP frame: {e}"))?;
        if frame.jsonrpc.as_deref() != Some("2.0") {
            return Err("unsupported ACP JSON-RPC version".into());
        }
        if let Some(method) = &frame.method
            && !matches!(
                method.as_str(),
                "session/update" | "session/request_permission" | "elicitation/create"
            )
        {
            return match frame.id {
                Some(id) => Ok(Self::UnknownRequest(id, method.clone())),
                None => Ok(Self::UnknownNotification(method.clone())),
            };
        }
        match (frame.method, frame.id, frame.result, frame.error) {
            (Some(method), None, None, None) if method == "session/update" => {
                let mut params = frame.params;
                let update = params.get_mut("update").map(Value::take).unwrap_or(params);
                SessionUpdate::parse(update).map(Self::Update)
            }
            (Some(method), Some(id), None, None) if method == "session/request_permission" => {
                serde_json::from_value(frame.params)
                    .map(|p| Self::Permission(id, p))
                    .map_err(|e| format!("invalid ACP permission request: {e}"))
            }
            (Some(method), Some(id), None, None) if method == "elicitation/create" => {
                serde_json::from_value(frame.params)
                    .map(|p| Self::Question(id, p))
                    .map_err(|e| format!("invalid ACP elicitation request: {e}"))
            }
            (Some(_), None, _, _) => Err("ACP request omitted its id".into()),
            (Some(_), Some(_), _, _) => Err("ACP request carried both result and error".into()),
            (None, Some(id), Some(result), None) => Ok(Self::Reply(id, Ok(result))),
            (None, Some(id), None, Some(error)) => Ok(Self::Reply(id, Err(error))),
            _ => Err("invalid ACP request or response envelope".into()),
        }
    }
}

/// `initialize` result (`v1::InitializeResponse`).
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeResult {
    /// Protocol version; only 1 is supported.
    pub protocol_version: u32,
    /// Agent capabilities.
    #[serde(default)]
    pub agent_capabilities: AgentCapabilities,
    /// Agent name/version.
    #[serde(default)]
    pub agent_info: Option<AgentInfo>,
}

/// The parts of `v1::AgentCapabilities` scode reads.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentCapabilities {
    /// Legacy flag: the agent supports `session/load`.
    #[serde(default)]
    pub load_session: bool,
    /// Session lifecycle capabilities.
    #[serde(default)]
    pub session_capabilities: Option<SessionCapabilities>,
}

/// The parts of `v1::SessionCapabilities` scode reads.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionCapabilities {
    /// `{}` when the agent supports `session/load`.
    #[serde(default)]
    pub load: Option<Value>,
}

impl AgentCapabilities {
    /// Whether `session/load` may be used.
    #[must_use]
    pub fn can_load(&self) -> bool {
        self.load_session
            || self
                .session_capabilities
                .as_ref()
                .is_some_and(|s| s.load.is_some())
    }
}

/// `v1::Implementation`.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentInfo {
    /// Agent name.
    pub name: String,
    /// Agent version.
    #[serde(default)]
    pub version: Option<String>,
}

impl InitializeResult {
    /// Parses and checks the protocol version.
    pub fn parse(value: Value) -> Result<Self, String> {
        let result: Self = serde_json::from_value(value)
            .map_err(|e| format!("invalid ACP initialize result: {e}"))?;
        if result.protocol_version != 1 {
            return Err(format!(
                "unsupported ACP protocol version {}",
                result.protocol_version
            ));
        }
        Ok(result)
    }
}

/// `session/new` result.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Opened {
    /// New session id.
    pub session_id: String,
    /// Session configuration options (`v1::SessionConfigOption[]`).
    #[serde(default)]
    pub config_options: Option<Value>,
    /// Legacy model list some agents still return.
    #[serde(default)]
    pub models: Option<Value>,
    /// Legacy agent list.
    #[serde(default)]
    pub agents: Option<Value>,
}

/// `session/load` result (`v1::LoadResponse`): every field is optional. Codex and Gemini
/// answer without a `sessionId`, so the requested id stays the session's.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Loaded {
    /// Session id, when the agent names one.
    #[serde(default)]
    pub session_id: Option<String>,
    /// Session configuration options (`v1::SessionConfigOption[]`).
    #[serde(default)]
    pub config_options: Option<Value>,
    /// Legacy model list.
    #[serde(default)]
    pub models: Option<Value>,
    /// Legacy agent list.
    #[serde(default)]
    pub agents: Option<Value>,
}

/// `session/prompt` result (`v1::PromptResponse`).
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptResult {
    /// Why the turn stopped.
    pub stop_reason: String,
}

/// A `session/update` (`v1::SessionUpdate`, tagged by `sessionUpdate`).
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "sessionUpdate", rename_all = "snake_case")]
pub enum SessionUpdate {
    /// `agent_message_chunk`.
    AgentMessageChunk {
        /// Content block.
        content: Chunk,
    },
    /// `agent_thought_chunk`.
    AgentThoughtChunk {
        /// Content block.
        content: Chunk,
    },
    /// `tool_call`.
    ToolCall(ToolCallUpdate),
    /// `tool_call_update`.
    ToolCallUpdate(ToolCallUpdate),
    /// `plan_update`.
    PlanUpdate(Value),
    /// `plan`: a whole plan (`{ type: "items" | "markdown", planId, entries | content }`).
    Plan(Value),
    /// `usage_update`.
    UsageUpdate(Value),
    /// `available_commands_update`.
    AvailableCommandsUpdate(Value),
    /// Any other (the enum is `non_exhaustive`): kept verbatim, not an error.
    #[serde(skip)]
    Other(Value),
}

impl SessionUpdate {
    fn parse(value: Value) -> Result<Self, String> {
        let tag = value
            .get("sessionUpdate")
            .and_then(Value::as_str)
            .unwrap_or("");
        match tag {
            "agent_message_chunk"
            | "agent_thought_chunk"
            | "tool_call"
            | "tool_call_update"
            | "plan_update"
            | "plan"
            | "usage_update"
            | "available_commands_update" => serde_json::from_value(value)
                .map_err(|e| format!("invalid ACP session/update: {e}")),
            _ => Ok(Self::Other(value)),
        }
    }
}

/// `v1::ToolCallUpdate` (also the shape of `v1::ToolCall`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ToolCallUpdate {
    /// Identifier within the session.
    pub tool_call_id: Option<String>,
    /// Programmatic tool name.
    pub name: Option<String>,
    /// Human-readable title.
    pub title: Option<String>,
    /// `read` / `edit` / `delete` / `move` / `search` / `execute` / `think` / `fetch` / …
    pub kind: Option<String>,
    /// `pending` / `in_progress` / `completed` / `failed`.
    pub status: Option<String>,
    /// Legacy single path (pre-schema agents).
    pub path: Option<String>,
    /// Touched locations.
    #[serde(default, deserialize_with = "null_default")]
    pub locations: Vec<Location>,
    /// Raw input.
    pub raw_input: Option<Value>,
}

/// `v1::ToolCallLocation`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Location {
    /// Path of the location.
    pub path: Option<String>,
}

/// `v1::ContentChunk`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Chunk {
    /// Text content; non-text blocks (image, audio, resource) have none.
    #[serde(default)]
    pub text: Option<String>,
}

/// `v1::PermissionOption`.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PermissionOption {
    /// Id to echo in the response.
    pub option_id: String,
    /// Label.
    #[serde(default)]
    pub name: Option<String>,
    /// `allow_once` / `allow_always` / `reject_once` / `reject_always`.
    #[serde(default)]
    pub kind: Option<String>,
}

/// `session/request_permission` params (`v1::RequestPermissionRequest`), with the legacy
/// `{ toolName, path, options }` shape accepted when `toolCall` is absent.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionRequest {
    /// Session the request belongs to.
    #[serde(default)]
    pub session_id: Option<String>,
    /// The tool call.
    #[serde(default)]
    pub tool_call: Option<ToolCallUpdate>,
    /// Legacy tool name.
    #[serde(default)]
    pub tool_name: Option<String>,
    /// Legacy path.
    #[serde(default)]
    pub path: Option<String>,
    /// The agent's own options (ids + labels).
    #[serde(default, deserialize_with = "null_default")]
    pub options: Vec<PermissionOption>,
}

impl PermissionRequest {
    /// Tool name: `toolCall.name`, else legacy `toolName`.
    #[must_use]
    pub fn tool_name(&self) -> Option<&str> {
        self.tool_call
            .as_ref()
            .and_then(|t| t.name.as_deref())
            .or(self.tool_name.as_deref())
    }

    /// Tool kind if known.
    #[must_use]
    pub fn tool_kind(&self) -> Option<&str> {
        self.tool_call.as_ref().and_then(|t| t.kind.as_deref())
    }

    /// Every target path of the request, in order and without repeats: each
    /// `toolCall.locations[].path`, then `toolCall.path`, then the legacy `path`; empty strings
    /// are skipped.
    #[must_use]
    pub fn targets(&self) -> Vec<&str> {
        fn push<'a>(targets: &mut Vec<&'a str>, path: Option<&'a str>) {
            if let Some(path) = path.filter(|path| !path.is_empty())
                && !targets.contains(&path)
            {
                targets.push(path);
            }
        }
        let mut targets: Vec<&str> = Vec::new();
        if let Some(call) = &self.tool_call {
            for location in &call.locations {
                push(&mut targets, location.path.as_deref());
            }
            push(&mut targets, call.path.as_deref());
        }
        push(&mut targets, self.path.as_deref());
        targets
    }

    /// First target (what the legacy `target` field of a permission request shows).
    #[must_use]
    pub fn target(&self) -> Option<&str> {
        self.targets().first().copied()
    }

    /// `toolCall.rawInput`.
    #[must_use]
    pub fn raw_input(&self) -> Option<&Value> {
        self.tool_call.as_ref().and_then(|t| t.raw_input.as_ref())
    }

    /// The option id of the first option of `kind`.
    #[must_use]
    pub fn option_of_kind(&self, kind: &str) -> Option<&str> {
        self.options
            .iter()
            .find(|o| o.kind.as_deref() == Some(kind))
            .map(|o| o.option_id.as_str())
    }

    /// The response for a selected option.
    #[must_use]
    pub fn selected(option_id: &str) -> Value {
        json!({ "outcome": { "outcome": "selected", "optionId": option_id } })
    }

    /// The response when the request is refused without an option.
    #[must_use]
    pub fn cancelled() -> Value {
        json!({ "outcome": { "outcome": "cancelled" } })
    }
}

/// `elicitation/create` params (`v1::CreateElicitationRequest`).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ElicitRequest {
    /// `form` for typed questions; anything else is an approval form (Codex style).
    #[serde(default)]
    pub mode: Option<String>,
    /// The question.
    #[serde(default)]
    pub message: String,
    /// JSON schema of the expected answer object.
    #[serde(default)]
    pub requested_schema: Option<Value>,
}

/// `accept` with `content`, `decline` or `cancel`.
#[must_use]
pub fn elicit_response(action: &str, content: Option<Value>) -> Value {
    let mut object = serde_json::Map::new();
    object.insert("action".into(), json!(action));
    if let Some(content) = content {
        object.insert("content".into(), content);
    }
    Value::Object(object)
}

/// Parses a typed value out of JSON or reports a typed failure.
pub fn parse_type<T: DeserializeOwned>(value: &Value, what: &str) -> Result<T, String> {
    serde_json::from_value(value.clone()).map_err(|e| format!("{what}: {e}"))
}

// SPDX-License-Identifier: Apache-2.0
// Adapted from Lane (references/lane, Apache-2.0): ext/core/src/acp.rs

const SECRET_PREFIXES: [&str; 6] = ["sk-", "AIza", "fal_", "fal-", "ghp_", "xoxb-"];

fn is_secret(token: &str) -> bool {
    token.len() >= 12 && SECRET_PREFIXES.iter().any(|p| token.starts_with(p))
}

/// Replaces credential-looking tokens (`sk-…`, `ghp_…`, `xoxb-…`, …) with `[REDACTED]`,
/// including a secret that is one path segment of a larger token (`…/ghp_…`). Applied to
/// every byte that leaves the service: event text and `data` strings, stderr tails, error
/// messages.
#[must_use]
pub fn redact_secrets(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for token in input.split_inclusive(char::is_whitespace) {
        let trimmed = token.trim_end();
        if is_secret(trimmed) {
            out.push_str("[REDACTED]");
        } else if trimmed.contains('/') {
            for piece in trimmed.split_inclusive('/') {
                let stem = piece.strip_suffix('/').unwrap_or(piece);
                if is_secret(stem) {
                    out.push_str("[REDACTED]");
                    out.push_str(&piece[stem.len()..]);
                } else {
                    out.push_str(piece);
                }
            }
        } else {
            out.push_str(trimmed);
        }
        out.push_str(&token[trimmed.len()..]);
    }
    out
}

/// [`redact_secrets`] over every string in `value` (object keys are left alone).
#[must_use]
pub fn redact_value(value: &Value) -> Value {
    match value {
        Value::String(text) => Value::String(redact_secrets(text)),
        Value::Array(items) => Value::Array(items.iter().map(redact_value).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, item)| (key.clone(), redact_value(item)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Splits `<think>…</think>` (and `AgentThoughtChunk`) text out of the visible stream.
/// `push` returns `(visible, thought)`; a partial tag is held back until completed.
#[derive(Default)]
pub struct ThinkStreamFilter {
    in_think: bool,
    pending: String,
}

impl ThinkStreamFilter {
    /// Feeds one chunk.
    pub fn push(&mut self, chunk: &str) -> (String, String) {
        self.pending.push_str(chunk);
        let (mut visible, mut thought) = (String::new(), String::new());
        loop {
            let tag = if self.in_think { "</think>" } else { "<think>" };
            let target = if self.in_think {
                &mut thought
            } else {
                &mut visible
            };
            if let Some(idx) = self.pending.find(tag) {
                target.push_str(&self.pending[..idx]);
                self.pending.drain(..idx + tag.len());
                self.in_think = !self.in_think;
            } else {
                let keep = self
                    .pending
                    .rfind('<')
                    .map(|i| &self.pending[i..])
                    .filter(|t| tag.starts_with(t))
                    .map_or(0, str::len);
                let safe_end = self.pending.len().saturating_sub(keep);
                if safe_end > 0 {
                    target.push_str(&self.pending[..safe_end]);
                    self.pending.drain(..safe_end);
                }
                break;
            }
        }
        (visible, thought)
    }

    /// Flushes whatever is held back at end of stream.
    #[must_use]
    pub fn flush(&mut self) -> String {
        std::mem::take(&mut self.pending)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initialize_line_is_jsonrpc_2() {
        let line = ClientRequest::initialize().to_line(INITIALIZE);
        let frame: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(frame["jsonrpc"], "2.0");
        assert_eq!(frame["method"], "initialize");
        assert_eq!(frame["params"]["protocolVersion"], 1);
        assert_eq!(
            frame["params"]["clientCapabilities"]["elicitation"]["form"],
            json!({})
        );
    }

    #[test]
    fn redacts_only_credential_tokens() {
        assert_eq!(
            redact_secrets("key sk-abcdefghijkl tail"),
            "key [REDACTED] tail"
        );
        assert_eq!(redact_secrets("sk-short"), "sk-short");
        assert_eq!(
            redact_secrets("/ws/proj/ghp_abcdefghijklmnop/x sk-abcdefghijkl"),
            "/ws/proj/[REDACTED]/x [REDACTED]"
        );
        assert_eq!(
            redact_secrets("desk-top-12345678 /usr/lib/task-123456789012"),
            "desk-top-12345678 /usr/lib/task-123456789012"
        );
    }

    #[test]
    fn think_filter_holds_partial_tags() {
        let mut filter = ThinkStreamFilter::default();
        assert_eq!(filter.push("ab<thi"), ("ab".into(), String::new()));
        assert_eq!(
            filter.push("nk>hid</think>visible"),
            ("visible".into(), "hid".into())
        );
    }
}
