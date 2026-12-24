//! Permission core: the deny-by-default screen applied to every `session/request_permission`
//! and `elicitation/create` before the host is asked.
//!
//! Adapted from Lane `ext/core/src/acp_process.rs` (`evaluate_permission_with_roots`,
//! `is_protected_home_scan`, `is_under_allowed_read_root`, `READ_ONLY_FS_TOOLS`) and
//! `ext/core/src/acp_questions.rs` (typed elicitation forms), Apache-2.0.
//!
//! Targets are resolved the way the kernel would ([`resolve`]: symlinks followed as far as the
//! path exists, `..` folded after them, the not-yet-existing tail appended lexically) under
//! canonical `roots` (the service canonicalises the workspace at `open`). A call is
//! auto-allowed only when it names at least one target, every target resolves inside the roots
//! and it is read-only (or the host opted into `autoApprove` and the call runs no command).
//! Targets that cannot be placed are refused: a `file://` URL with a host part, percent-encoded
//! path syntax (the agent CLI may decode it), `$`-expansions, leading whitespace, a dangling
//! symlink or a symlink loop. This is a policy screen in front of the user's consent, **not** a
//! sandbox: the agent CLI runs with the user's own rights (see `research/notes/core-acp.md`,
//! security review).

use std::io;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

// SPDX-License-Identifier: Apache-2.0
// Adapted from Lane (references/lane, Apache-2.0): ext/core/src/acp_process.rs

const READ_ONLY_FS_TOOLS: &[&str] = &[
    "read_file",
    "read",
    "view_file",
    "view_file_outline",
    "view_code_item",
    "list_dir",
    "list_files",
    "find_by_name",
    "grep_search",
    "grep",
    "glob",
    "search_files",
    "ls",
    "cat",
];

const READ_ONLY_KINDS: &[&str] = &["read", "search", "think"];

/// Outcome of the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    /// Auto-allowed (read-only inside the roots, or `auto_approve` short-circuit).
    Allow,
    /// Refused without asking the user.
    Deny,
    /// Ask the host; the agent's own option ids are forwarded.
    Ask,
}

/// What the user answered to a `Ask`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The option the host picked is an `allow_*` kind (or the agent's first option).
    Allow,
    /// Any other option.
    Deny,
}

fn bare_mcp_tool_name<'a>(tool_name: &'a str, known: &[&'static str]) -> &'a str {
    let t = tool_name.trim();
    if known.contains(&t) {
        return t;
    }
    for delim in ["__", ":", "/", "."] {
        if let Some((_, rest)) = t.rsplit_once(delim)
            && !rest.is_empty()
        {
            return rest;
        }
    }
    known
        .iter()
        .copied()
        .find(|&k| {
            t.strip_suffix(k)
                .is_some_and(|p| p.ends_with('_') && p.len() > 1)
        })
        .unwrap_or(t)
}

/// Read-only by tool name (`mcp__server__read_file`, `Read(…)`, `ls`) or by `toolCall.kind`.
/// A `kind` that is present and not read-only (`edit`, `delete`, `execute`, `write`, …) wins
/// over the name: mixed signals never auto-allow.
#[must_use]
pub fn is_read_only_tool(tool_name: Option<&str>, tool_kind: Option<&str>) -> bool {
    if let Some(kind) = tool_kind {
        return READ_ONLY_KINDS.contains(&kind);
    }
    let Some(name) = tool_name else {
        return false;
    };
    let trimmed = name.trim();
    if READ_ONLY_FS_TOOLS.contains(&bare_mcp_tool_name(trimmed, READ_ONLY_FS_TOOLS)) {
        return true;
    }
    let head = trimmed
        .split(|c: char| c.is_whitespace() || c == '(')
        .next()
        .unwrap_or(trimmed)
        .to_ascii_lowercase();
    READ_ONLY_FS_TOOLS.contains(&bare_mcp_tool_name(&head, READ_ONLY_FS_TOOLS))
}

fn has_windows_drive(rel: &str) -> bool {
    let bytes = rel.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

/// Absolute, drive-lettered, or containing a `..` segment.
#[must_use]
pub fn is_absolute_or_unsafe(path: &str) -> bool {
    path.contains("..")
        || path.starts_with('/')
        || path.starts_with('\\')
        || has_windows_drive(path)
        || Path::new(path).is_absolute()
}

fn is_percent_encoded(target: &str) -> bool {
    ["%2e", "%2f", "%5c"]
        .iter()
        .any(|seq| target.to_ascii_lowercase().contains(seq))
}

fn path_of(target: &str) -> Option<&str> {
    match target.strip_prefix("file://") {
        Some(rest) if rest.starts_with('/') => Some(rest),
        Some(_) => None,
        None => Some(target),
    }
}

/// Joins `target` to `base` (`file://` stripped, `.` dropped); `..` segments are kept for
/// [`resolve`], which folds them after symlinks. `None` for targets that cannot be placed
/// inside a POSIX workspace: a Windows drive prefix, a `\\` root, a `~` path, a `file://` URL
/// with a host part (`file:///x` is absolute), percent-encoded path syntax, `$` or leading
/// whitespace.
#[must_use]
pub fn lexical_join(base: &Path, target: &str) -> Option<PathBuf> {
    if has_windows_drive(target)
        || target.starts_with('~')
        || target.starts_with('\\')
        || target.starts_with(char::is_whitespace)
        || target.contains('$')
        || is_percent_encoded(target)
    {
        return None;
    }
    let path = Path::new(path_of(target)?);
    let mut out = if path.is_absolute() {
        PathBuf::new()
    } else {
        base.to_path_buf()
    };
    for component in path.components() {
        match component {
            Component::RootDir => out.push("/"),
            Component::CurDir => {}
            Component::ParentDir => out.push(".."),
            Component::Normal(part) => out.push(part),
            Component::Prefix(_) => return None,
        }
    }
    Some(out)
}

/// Resolves `path` the way the kernel would as far as it exists: every existing component is
/// canonicalised (symlinks followed, `..` folded afterwards), the not-yet-existing tail is
/// appended lexically. `None` when an existing component cannot be resolved (a dangling
/// symlink, a loop, a missing permission) or a prefix is not POSIX.
#[must_use]
pub fn resolve(path: &Path) -> Option<PathBuf> {
    let mut resolved = PathBuf::new();
    let mut missing = false;
    for component in path.components() {
        match component {
            Component::RootDir => resolved.push("/"),
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            Component::Normal(name) => {
                let candidate = resolved.join(name);
                if !missing {
                    match std::fs::symlink_metadata(&candidate) {
                        Ok(_) => {
                            resolved = std::fs::canonicalize(&candidate).ok()?;
                            continue;
                        }
                        Err(error) if error.kind() == io::ErrorKind::NotFound => missing = true,
                        Err(_) => return None,
                    }
                }
                resolved = candidate;
            }
            Component::Prefix(_) => return None,
        }
    }
    Some(resolved)
}

/// Why a target is not inside the roots.
#[derive(Debug, PartialEq, Eq)]
enum Outside {
    /// Cannot be placed at all.
    Unplaceable,
    /// Resolves to a path outside every root.
    Outside,
}

fn place<'a>(roots: &'a [PathBuf], target: &str) -> Result<&'a PathBuf, Outside> {
    let root = roots.first().ok_or(Outside::Unplaceable)?;
    let joined = lexical_join(root, target).ok_or(Outside::Unplaceable)?;
    let resolved = resolve(&joined).ok_or(Outside::Unplaceable)?;
    roots
        .iter()
        .find(|root| resolved.starts_with(root))
        .ok_or(Outside::Outside)
}

/// Whether a tool call's `rawInput` carries a shell command: an object key `command`/`cmd`
/// (any case) holding a non-empty string or list, at any depth.
#[must_use]
pub fn holds_command(raw_input: Option<&Value>) -> bool {
    fn any(value: &Value) -> bool {
        match value {
            Value::Object(map) => map.iter().any(|(key, value)| {
                let key = key.to_ascii_lowercase();
                if matches!(key.as_str(), "command" | "cmd")
                    && match value {
                        Value::String(text) => !text.trim().is_empty(),
                        Value::Array(items) => !items.is_empty(),
                        _ => false,
                    }
                {
                    return true;
                }
                any(value)
            }),
            Value::Array(items) => items.iter().any(any),
            _ => false,
        }
    }
    any(raw_input.unwrap_or(&Value::Null))
}

fn is_protected_home_scan(tool_name: &str) -> bool {
    let lower = tool_name.to_ascii_lowercase();
    if !["find ", "rg ", "grep ", "ls ", "fd ", "mdfind "]
        .iter()
        .any(|c| lower.contains(c))
    {
        return false;
    }
    const PROTECTED: &[&str] = &[
        " ~",
        "~/",
        "$home",
        "${home}",
        "/desktop",
        "/documents",
        "/pictures",
        "/music",
        "/movies",
        "/downloads",
        "/library/cloudstorage",
        "/library/mobile documents",
        "photos library",
    ];
    PROTECTED.iter().any(|t| lower.contains(t))
}

/// The screen. `targets` are the tool's paths (every `toolCall.locations[].path`, the legacy
/// `path`s), `raw_input` its `rawInput`, `roots` the canonical workspace root(s). Returns the
/// decision and a human reason. A call that names no target is never auto-allowed.
#[must_use]
pub fn evaluate(
    tool_name: Option<&str>,
    tool_kind: Option<&str>,
    targets: &[&str],
    raw_input: Option<&Value>,
    auto_approve: bool,
    roots: &[PathBuf],
) -> (Decision, String) {
    if let Some(name) = tool_name
        && is_protected_home_scan(name)
    {
        return (Decision::Deny, "scan of the home directory refused".into());
    }
    let name = tool_name.unwrap_or("tool");
    decide(
        is_read_only_tool(tool_name, tool_kind),
        targets,
        tool_kind == Some("execute") || holds_command(raw_input),
        auto_approve,
        roots,
        name,
    )
}

fn decide(
    read_only: bool,
    targets: &[&str],
    command: bool,
    auto_approve: bool,
    roots: &[PathBuf],
    name: &str,
) -> (Decision, String) {
    let targets: Vec<&str> = targets
        .iter()
        .copied()
        .filter(|target| !target.trim().is_empty())
        .collect();
    if targets.is_empty() {
        return (
            Decision::Ask,
            format!("{name} names no target inside the workspace: needs consent"),
        );
    }
    for target in &targets {
        match place(roots, target) {
            Ok(_) => {}
            Err(Outside::Outside) => {
                return (
                    Decision::Deny,
                    format!("target {target} resolves outside the workspace"),
                );
            }
            Err(Outside::Unplaceable) => {
                return (
                    Decision::Deny,
                    format!("target {target} cannot be placed inside the workspace"),
                );
            }
        }
    }
    if read_only {
        return (
            Decision::Allow,
            format!("read-only {name} inside the workspace"),
        );
    }
    if command {
        return (
            Decision::Ask,
            format!("{name} runs a command: needs consent"),
        );
    }
    ask_or_allow(auto_approve, name)
}

fn ask_or_allow(auto_approve: bool, name: &str) -> (Decision, String) {
    if auto_approve {
        (Decision::Allow, format!("{name} auto-approved"))
    } else {
        (Decision::Ask, format!("{name} needs consent"))
    }
}

/// Classifies the option the host picked: `allow_*` kinds allow; unknown kinds allow only
/// when the id itself says so.
#[must_use]
pub fn verdict_of(option_id: &str, kind: Option<&str>) -> Verdict {
    let allow = match kind {
        Some(kind) => kind.starts_with("allow"),
        None => option_id.starts_with("allow"),
    };
    if allow { Verdict::Allow } else { Verdict::Deny }
}

// SPDX-License-Identifier: Apache-2.0
// Adapted from Lane (references/lane, Apache-2.0): ext/core/src/acp_questions.rs

/// Kind of one elicitation field.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FieldKind {
    /// Free text.
    Text,
    /// Float.
    Number,
    /// Integer.
    Integer,
    /// Boolean.
    Boolean,
    /// One of `choices`.
    Choice,
    /// Several of `choices`.
    Multiple,
}

/// One choice of a `choice` / `multiple` field.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    /// Value sent back.
    pub value: String,
    /// Label.
    pub title: String,
    /// Longer explanation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// One typed question field.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Field {
    /// Property name in the answer object.
    pub name: String,
    /// Label.
    pub title: String,
    /// Longer explanation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Whether the answer must contain it.
    pub required: bool,
    /// Kind.
    pub kind: FieldKind,
    /// Choices (`choice`, `multiple`).
    pub choices: Vec<Choice>,
}

/// A typed elicitation question built from `requestedSchema`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Question {
    /// Title (the agent's message).
    pub title: String,
    /// Fields.
    pub fields: Vec<Field>,
}

fn choices(schema: &Value, titled: &str) -> Option<Vec<Choice>> {
    if let Some(options) = schema.get(titled) {
        return options
            .as_array()?
            .iter()
            .map(|o| {
                Some(Choice {
                    value: o["const"].as_str()?.to_owned(),
                    title: o["title"].as_str()?.to_owned(),
                    description: o["description"].as_str().map(str::to_owned),
                })
            })
            .collect();
    }
    schema
        .get("enum")?
        .as_array()?
        .iter()
        .map(|v| {
            let value = v.as_str()?.to_owned();
            Some(Choice {
                title: value.clone(),
                value,
                description: None,
            })
        })
        .collect()
}

fn field(name: &str, schema: &Value, required: bool) -> Option<Field> {
    let (kind, choices) = match schema["type"].as_str()? {
        "string" if schema.get("oneOf").is_some() || schema.get("enum").is_some() => {
            (FieldKind::Choice, choices(schema, "oneOf")?)
        }
        "string" => (FieldKind::Text, Vec::new()),
        "number" => (FieldKind::Number, Vec::new()),
        "integer" => (FieldKind::Integer, Vec::new()),
        "boolean" => (FieldKind::Boolean, Vec::new()),
        "array" => (FieldKind::Multiple, choices(&schema["items"], "anyOf")?),
        _ => return None,
    };
    Some(Field {
        name: name.to_owned(),
        title: schema["title"].as_str().unwrap_or(name).to_owned(),
        description: schema["description"].as_str().map(str::to_owned),
        required,
        kind,
        choices,
    })
}

/// Builds the typed question from an `elicitation/create` `requestedSchema`; `None` when the
/// schema is not an object or a property has an unsupported type (the form is then declined).
#[must_use]
pub fn question_from_schema(message: &str, schema: &Value) -> Option<Question> {
    if schema["type"].as_str()? != "object" {
        return None;
    }
    let required = schema["required"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>())
        .unwrap_or_default();
    let properties = schema["properties"].as_object()?;
    if required.iter().any(|name| !properties.contains_key(*name)) {
        return None;
    }
    let fields = properties
        .iter()
        .map(|(name, shape)| field(name, shape, required.contains(&name.as_str())))
        .collect::<Option<Vec<_>>>()?;
    Some(Question {
        title: message.to_owned(),
        fields,
    })
}

fn valid(field: &Field, schema: &Value, value: &Value) -> bool {
    let offered = |v: &Value| field.choices.iter().any(|c| v.as_str() == Some(&c.value));
    let within = |len: usize, min: &str, max: &str| {
        schema[min].as_u64().is_none_or(|m| len as u64 >= m)
            && schema[max].as_u64().is_none_or(|m| len as u64 <= m)
    };
    match field.kind {
        FieldKind::Text => value.as_str().is_some_and(|text| {
            within(text.chars().count(), "minLength", "maxLength")
                && schema["pattern"]
                    .as_str()
                    .is_none_or(|p| regex::Regex::new(p).is_ok_and(|re| re.is_match(text)))
        }),
        FieldKind::Choice => offered(value),
        FieldKind::Boolean => value.is_boolean(),
        FieldKind::Number | FieldKind::Integer => value.as_f64().is_some_and(|v| {
            (field.kind != FieldKind::Integer || v.fract() == 0.0)
                && schema["minimum"].as_f64().is_none_or(|m| v >= m)
                && schema["maximum"].as_f64().is_none_or(|m| v <= m)
        }),
        FieldKind::Multiple => value.as_array().is_some_and(|vals| {
            within(vals.len(), "minItems", "maxItems")
                && vals
                    .iter()
                    .enumerate()
                    .all(|(i, v)| offered(v) && !vals[..i].contains(v))
        }),
    }
}

/// Validates the host's answer `content` against the schema. `Err` carries the message shown
/// to the user (the request fails with `E_PARSE`).
pub fn validate_answer(question: &Question, schema: &Value, content: &Value) -> Result<(), String> {
    let object = content
        .as_object()
        .ok_or_else(|| "answer must be an object".to_owned())?;
    let properties = schema["properties"]
        .as_object()
        .ok_or("schema has no properties")?;
    if object.keys().any(|name| !properties.contains_key(name)) {
        return Err("the answer contains an unknown field".into());
    }
    for field in &question.fields {
        match object.get(&field.name) {
            Some(value) if !valid(field, &properties[&field.name], value) => {
                return Err(format!("check the answer to {}", field.title));
            }
            None if field.required => return Err(format!("answer {}", field.title)),
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roots() -> Vec<PathBuf> {
        vec![PathBuf::from("/ws/proj")]
    }

    fn d(tool: Option<&str>, kind: Option<&str>, targets: &[&str], auto: bool) -> Decision {
        evaluate(tool, kind, targets, None, auto, &roots()).0
    }

    #[test]
    fn read_only_inside_is_allowed_without_asking() {
        assert_eq!(
            d(Some("read_file"), None, &["src/lib.rs"], false),
            Decision::Allow
        );
        assert_eq!(d(Some("edit"), None, &["src/lib.rs"], false), Decision::Ask);
    }

    #[test]
    fn outside_root_is_denied_without_asking() {
        for target in ["../etc/passwd", "/etc/passwd", "src/../../x", "C:\\x"] {
            assert_eq!(
                d(Some("read_file"), None, &[target], true),
                Decision::Deny,
                "{target}"
            );
        }
        assert_eq!(
            d(Some("read_file"), None, &["src/lib.rs", "../x"], true),
            Decision::Deny,
            "every target must be inside"
        );
    }

    #[test]
    fn unresolvable_targets_are_denied() {
        for target in [
            "file://localhost/etc/passwd",
            "file://%2e%2e/etc/passwd",
            "file://%2E./x",
            "a%2fb",
            "a%5Cb",
            "$HOME/x",
            " x",
        ] {
            assert_eq!(
                d(Some("read_file"), None, &[target], true),
                Decision::Deny,
                "{target}"
            );
            assert!(lexical_join(&roots()[0], target).is_none(), "{target}");
        }
        assert_eq!(
            lexical_join(&roots()[0], "file:///ws/proj/x"),
            Some(PathBuf::from("/ws/proj/x"))
        );
        assert_eq!(
            lexical_join(&roots()[0], "file:///etc/passwd"),
            Some(PathBuf::from("/etc/passwd"))
        );
        assert_eq!(
            lexical_join(&roots()[0], "src/../x"),
            Some(PathBuf::from("/ws/proj/src/../x")),
            "`..` is left for resolve"
        );
    }

    #[test]
    fn kind_wins_over_a_read_only_name() {
        for kind in ["edit", "delete", "execute", "write", "fetch"] {
            assert!(!is_read_only_tool(Some("read_file"), Some(kind)), "{kind}");
            assert_eq!(
                d(Some("read_file"), Some(kind), &["src/x"], false),
                Decision::Ask,
                "{kind}"
            );
            assert_eq!(
                d(Some("read_file"), Some(kind), &["../x"], false),
                Decision::Deny,
                "{kind}"
            );
        }
        assert!(is_read_only_tool(Some("read_file"), Some("read")));
        assert!(is_read_only_tool(Some("read_file"), None));
    }

    #[test]
    fn auto_approve_only_short_circuits_the_ask() {
        assert_eq!(
            d(Some("edit"), None, &["src/lib.rs"], true),
            Decision::Allow
        );
        assert_eq!(d(Some("edit"), None, &["../x"], true), Decision::Deny);
        assert_eq!(
            d(Some("find ~ -name secret"), None, &[], true),
            Decision::Deny
        );
    }

    #[test]
    fn no_target_is_never_auto_allowed() {
        assert_eq!(d(Some("edit"), None, &[], true), Decision::Ask);
        assert_eq!(d(Some("read"), Some("read"), &[], true), Decision::Ask);
        assert_eq!(d(Some("read_file"), None, &["", " "], true), Decision::Ask);
        assert_eq!(d(None, Some("read"), &[], false), Decision::Ask);
    }

    #[test]
    fn a_command_in_the_raw_input_or_an_execute_is_never_auto_approved() {
        for raw in [
            serde_json::json!({ "command": "ls" }),
            serde_json::json!({ "rawParams": { "Cmd": ["sh"] } }),
            serde_json::json!([{ "command": "x" }]),
        ] {
            assert!(holds_command(Some(&raw)), "{raw}");
            assert_eq!(
                evaluate(Some("edit"), None, &["src/x"], Some(&raw), true, &roots()).0,
                Decision::Ask,
                "{raw}"
            );
        }
        for raw in [
            serde_json::json!({ "path": "src/x", "oldText": "a", "newText": "b" }),
            serde_json::json!({ "command": "" }),
            serde_json::json!({ "cmd": [] }),
            serde_json::json!(null),
        ] {
            assert!(!holds_command(Some(&raw)), "{raw}");
        }
        assert!(!holds_command(None));
        assert_eq!(
            d(None, Some("execute"), &["src/x"], true),
            Decision::Ask,
            "an execute is a command"
        );
        assert_eq!(d(None, Some("execute"), &["src/x"], false), Decision::Ask);
    }

    #[test]
    fn resolve_follows_symlinks_folds_dotdot_after_them_and_keeps_the_missing_tail() {
        let dir = tempfile::tempdir_in(std::env::temp_dir()).unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::create_dir_all(root.join("dir")).unwrap();
        std::fs::write(root.join("dir/file"), "x").unwrap();
        std::os::unix::fs::symlink(root.join("dir/file"), root.join("link")).unwrap();
        std::os::unix::fs::symlink("/etc", root.join("etc")).unwrap();
        std::os::unix::fs::symlink(root.join("missing"), root.join("dangling")).unwrap();
        std::os::unix::fs::symlink(root.join("loop_b"), root.join("loop_a")).unwrap();
        std::os::unix::fs::symlink(root.join("loop_a"), root.join("loop_b")).unwrap();
        assert_eq!(
            resolve(&root.join("dir/../link")),
            Some(root.join("dir/file"))
        );
        assert_eq!(
            resolve(&root.join("link/../file")),
            Some(root.join("dir/file"))
        );
        assert_eq!(
            resolve(&root.join("etc/passwd")),
            Some(PathBuf::from("/etc/passwd"))
        );
        assert_eq!(
            resolve(&root.join("etc/../etc/passwd")),
            Some(PathBuf::from("/etc/passwd"))
        );
        assert_eq!(
            resolve(&root.join("dir/new/file")),
            Some(root.join("dir/new/file"))
        );
        assert_eq!(
            resolve(&root.join("dir/new/../file")),
            Some(root.join("dir/file"))
        );
        assert_eq!(resolve(&root.join("missing/../x")), Some(root.join("x")));
        assert_eq!(resolve(&root.join("dangling")), None);
        assert_eq!(resolve(&root.join("loop_a")), None);
        assert_eq!(
            resolve(&root.join("link/new")),
            None,
            "a file is not a directory"
        );
        assert_eq!(resolve(Path::new("/")), Some(PathBuf::from("/")));
        assert_eq!(resolve(Path::new("/..")), Some(PathBuf::from("/")));
        assert_eq!(
            d(Some("read_file"), None, &["link"], false),
            Decision::Allow
        );
        let roots = vec![root.clone()];
        assert_eq!(
            evaluate(Some("edit"), None, &["link"], None, true, &roots).0,
            Decision::Allow,
            "a link to a file inside the root is inside"
        );
        assert_eq!(
            evaluate(Some("read_file"), None, &["etc/passwd"], None, true, &roots).0,
            Decision::Deny,
            "a link to /etc leaves the root"
        );
        assert_eq!(
            evaluate(Some("edit"), None, &["dangling"], None, true, &roots).0,
            Decision::Deny
        );
        assert_eq!(
            evaluate(Some("edit"), None, &["loop_a/x"], None, true, &roots).0,
            Decision::Deny
        );
    }
}
