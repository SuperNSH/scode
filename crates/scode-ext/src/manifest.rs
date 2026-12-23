//! `scode.json`: the extension manifest and its bounded-JSON validators.
//!
//! Adapted from darkline `crates/plugins/src/manifest.rs` (MIT OR Apache-2.0): a manifest is
//! data only, every limit is checked before anything runs, unknown keys are refused, and a
//! contribution requires its capability. The schema is scode's (`docs/prd/070-extensions.md` §5
//! as scoped by the C4 architecture: `name`, `version`, `api`, `capabilities`,
//! `contributions`, `permissions: none`).

use std::collections::BTreeSet;

use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::capability::{self, Capability};

/// Maximum serialized manifest size.
pub const MAX_MANIFEST_BYTES: usize = 256 * 1024;
/// Maximum JSON nesting depth.
pub const MAX_DEPTH: usize = 16;
/// Maximum byte length of any one string.
pub const MAX_STRING_BYTES: usize = 4096;
/// Maximum number of capabilities.
pub const MAX_CAPABILITIES: usize = 16;
/// Maximum number of contributions across every category.
pub const MAX_CONTRIBUTIONS: usize = 256;
/// Maximum byte length of `name`, `version` and `api`.
pub const MAX_SHORT_BYTES: usize = 64;
/// The only manifest API range accepted.
pub const API_RANGE: &str = "^1";
/// The prefix every extension name carries.
pub const NAME_PREFIX: &str = "ext.";

/// A contributed command (`commands` need no capability: they run host-scoped).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandContribution {
    /// Command id, unique inside the extension (`[a-z0-9._-]`, ≤ 64 bytes).
    pub id: String,
    /// Title shown in the palette.
    pub title: String,
}

/// A contributed decoration style token.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DecorationContribution {
    /// Style token the extension may reference from `decorations.set`.
    pub token: String,
}

/// A contributed diagnostics owner.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiagnosticContribution {
    /// Owner id used by `diagnostics.publish`.
    pub owner: String,
}

/// A contributed status-bar item.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatusContribution {
    /// Item id.
    pub id: String,
    /// Initial text.
    pub text: String,
}

/// Contribution points; read before the wasm starts so the palette works without running code.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Contributions {
    /// Commands.
    #[serde(default)]
    pub commands: Vec<CommandContribution>,
    /// Decoration tokens.
    #[serde(default)]
    pub decorations: Vec<DecorationContribution>,
    /// Diagnostics owners.
    #[serde(default)]
    pub diagnostics: Vec<DiagnosticContribution>,
    /// Status items.
    #[serde(default)]
    pub status: Vec<StatusContribution>,
}

/// One contribution, for [`Contribution::requires`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Contribution {
    /// A command.
    Command,
    /// A decoration.
    Decoration,
    /// A diagnostics owner.
    Diagnostic,
    /// A status item.
    Status,
}

impl Contribution {
    /// The capability a contribution of this kind needs in the manifest.
    #[must_use]
    pub const fn requires(self) -> Option<Capability> {
        match self {
            Contribution::Command => None,
            Contribution::Decoration => Some(Capability::EditorDecorations),
            Contribution::Diagnostic => Some(Capability::EditorDiagnostics),
            Contribution::Status => Some(Capability::UiStatus),
        }
    }
}

/// The only permissions block v1 accepts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Permissions {
    /// No ambient permissions.
    None,
}

/// The manifest. Every field is data; nothing here grants an effect on its own.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// `ext.<reverse-domain>`.
    pub name: String,
    /// semver.
    pub version: String,
    /// Host API range; only `^1` in v1.
    pub api: String,
    /// Requested capabilities (deny by default until consented).
    pub capabilities: Vec<Capability>,
    /// Contribution points.
    #[serde(default)]
    pub contributions: Contributions,
    /// Must be `none`.
    pub permissions: Permissions,
}

impl Manifest {
    /// Whether the manifest requests `capability` (with legacy folding).
    #[must_use]
    pub fn has(&self, capability: Capability) -> bool {
        capability::has(&self.capabilities, capability)
    }

    /// Structural validation beyond serde: identifiers, limits, implied capabilities,
    /// contributions' capabilities.
    pub fn validate(&self) -> ScodeResult<()> {
        valid_short(&self.name)?;
        if !self.name.starts_with(NAME_PREFIX) || self.name.len() == NAME_PREFIX.len() {
            return Err(package("name must start with 'ext.'"));
        }
        let reverse = &self.name[NAME_PREFIX.len()..];
        let labels: Vec<&str> = reverse.split('.').collect();
        if labels.len() < 2
            || labels.iter().any(|label| {
                label.is_empty()
                    || !label
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
                    || !label
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
            })
        {
            return Err(package("name must be ext.<reverse-domain>"));
        }
        valid_short(&self.version)?;
        if !valid_version(&self.version) {
            return Err(package("version must be semver"));
        }
        if self.api != API_RANGE {
            return Err(package("api must be '^1'"));
        }
        if self.capabilities.len() > MAX_CAPABILITIES {
            return Err(limit("too many capabilities"));
        }
        capability::check_distinct(&self.capabilities, "manifest capabilities")?;
        for capability in &self.capabilities {
            if let Some(implied) = capability.implies()
                && !self.has(implied)
            {
                return Err(ScodeError::new(
                    ErrorCode::Permission,
                    format!("{capability} requires {implied} in the manifest"),
                ));
            }
        }
        self.validate_contributions()?;
        Ok(())
    }

    /// Every contribution must be well-formed, unique, inside the caps, and covered.
    fn validate_contributions(&self) -> ScodeResult<()> {
        let groups: [(&str, Vec<&str>, Option<Capability>); 4] = [
            (
                "commands",
                self.contributions
                    .commands
                    .iter()
                    .map(|c| c.id.as_str())
                    .collect(),
                Contribution::Command.requires(),
            ),
            (
                "decorations",
                self.contributions
                    .decorations
                    .iter()
                    .map(|c| c.token.as_str())
                    .collect(),
                Contribution::Decoration.requires(),
            ),
            (
                "diagnostics",
                self.contributions
                    .diagnostics
                    .iter()
                    .map(|c| c.owner.as_str())
                    .collect(),
                Contribution::Diagnostic.requires(),
            ),
            (
                "status",
                self.contributions
                    .status
                    .iter()
                    .map(|c| c.id.as_str())
                    .collect(),
                Contribution::Status.requires(),
            ),
        ];
        let total: usize = groups.iter().map(|(_, ids, _)| ids.len()).sum();
        if total > MAX_CONTRIBUTIONS {
            return Err(limit("too many contributions"));
        }
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        for (what, ids, requires) in &groups {
            if !ids.is_empty()
                && let Some(capability) = requires
                && !self.has(*capability)
            {
                return Err(ScodeError::new(
                    ErrorCode::Permission,
                    format!("{what} contributions require {capability}"),
                ));
            }
            for id in ids {
                if !valid_id(id) || !seen.insert(id) {
                    return Err(package(format!(
                        "invalid or duplicate contribution id in {what}"
                    )));
                }
            }
        }
        for command in &self.contributions.commands {
            valid_text(&command.title)?;
        }
        for status in &self.contributions.status {
            valid_text(&status.text)?;
        }
        Ok(())
    }
}

fn package(message: impl Into<String>) -> ScodeError {
    ScodeError::new(ErrorCode::Parse, message)
}

fn limit(message: impl Into<String>) -> ScodeError {
    ScodeError::new(ErrorCode::Parse, message)
}

fn valid_short(value: &str) -> ScodeResult<()> {
    if value.is_empty() || value.len() > MAX_SHORT_BYTES || value.trim() != value {
        return Err(package("short string empty, padded or too long"));
    }
    if value.chars().any(forbidden_char) {
        return Err(package("control or bidi character in short string"));
    }
    Ok(())
}

fn valid_text(value: &str) -> ScodeResult<()> {
    if value.len() > MAX_STRING_BYTES || value.chars().any(forbidden_char) {
        return Err(package("text too long or with control/bidi characters"));
    }
    Ok(())
}

fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_' | '.'))
}

fn valid_version(value: &str) -> bool {
    let core = value.split(['-', '+']).next().unwrap_or("");
    let parts: Vec<&str> = core.split('.').collect();
    parts.len() == 3
        && parts.iter().all(|part| {
            !part.is_empty()
                && (*part == "0" || !part.starts_with('0'))
                && part.chars().all(|c| c.is_ascii_digit())
        })
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'))
}

fn forbidden_char(c: char) -> bool {
    matches!(
        c as u32,
        0x00..=0x1F
            | 0x7F..=0x9F
            | 0x061C
            | 0x180E
            | 0x200B..=0x200F
            | 0x2028..=0x202E
            | 0x2060..=0x206F
            | 0xFEFF
    )
}

/// Checks a parsed JSON document against the depth and string caps without recursing per
/// level beyond the cap: a deeper document is refused at depth `MAX_DEPTH + 1`.
pub fn check_json(value: &Value) -> ScodeResult<()> {
    let mut stack = vec![(value, 0usize)];
    while let Some((node, depth)) = stack.pop() {
        if depth > MAX_DEPTH {
            return Err(limit("manifest deeper than 16 levels"));
        }
        match node {
            Value::String(text) => {
                if text.len() > MAX_STRING_BYTES {
                    return Err(limit("string over 4 KiB"));
                }
            }
            Value::Array(items) => stack.extend(items.iter().map(|item| (item, depth + 1))),
            Value::Object(map) => {
                for (key, item) in map {
                    if key.len() > MAX_STRING_BYTES {
                        return Err(limit("key over 4 KiB"));
                    }
                    stack.push((item, depth + 1));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Parses and validates `scode.json` bytes: size, UTF-8, depth, strings, unknown keys,
/// duplicate keys (the typed pass rejects them; the `Value` pass would collapse them), duplicate
/// capabilities, implications, contributions. Never panics on untrusted input.
pub fn parse_manifest(bytes: &[u8]) -> ScodeResult<Manifest> {
    if bytes.len() > MAX_MANIFEST_BYTES {
        return Err(limit("manifest over 256 KiB"));
    }
    let text = std::str::from_utf8(bytes).map_err(|_| package("manifest is not UTF-8"))?;
    let value: Value = serde_json::from_str(text).map_err(|_| package("manifest is not JSON"))?;
    check_json(&value)?;
    let manifest: Manifest =
        serde_json::from_str(text).map_err(|e| package(format!("invalid manifest: {e}")))?;
    manifest.validate()?;
    Ok(manifest)
}

/// Serializes a validated manifest.
pub fn serialize_manifest(manifest: &Manifest) -> ScodeResult<Vec<u8>> {
    manifest.validate()?;
    serde_json::to_vec(manifest)
        .map_err(|_| ScodeError::new(ErrorCode::Internal, "manifest serialization failed"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(capabilities: &[Capability]) -> Manifest {
        Manifest {
            name: "ext.acme.todo".to_owned(),
            version: "1.2.0".to_owned(),
            api: "^1".to_owned(),
            capabilities: capabilities.to_vec(),
            contributions: Contributions::default(),
            permissions: Permissions::None,
        }
    }

    fn json_for(m: &Manifest) -> String {
        serde_json::to_string(m).unwrap()
    }

    #[test]
    fn valid_manifest_round_trips() {
        let m = manifest(&[Capability::EditorRead, Capability::EditorDecorations]);
        let bytes = serialize_manifest(&m).unwrap();
        assert_eq!(parse_manifest(&bytes).unwrap(), m);
    }

    #[test]
    fn prd_shaped_manifest_parses() {
        let text = r#"{"name":"ext.acme.todo","version":"1.2.0","api":"^1","capabilities":["editor.read","editor.decorations","ui.status"],"contributions":{"commands":[{"id":"todo.scan","title":"Todo: Scan"}],"decorations":[{"token":"todo"}],"status":[{"id":"todo.count","text":"0"}]},"permissions":"none"}"#;
        let m = parse_manifest(text.as_bytes()).unwrap();
        assert_eq!(m.contributions.commands.len(), 1);
        assert_eq!(m.contributions.decorations[0].token, "todo");
        assert_eq!(Contribution::Status.requires(), Some(Capability::UiStatus));
        assert_eq!(Contribution::Command.requires(), None);
    }

    #[test]
    fn over_grant_of_contributions_is_refused() {
        let mut m = manifest(&[Capability::EditorRead]);
        m.contributions
            .decorations
            .push(DecorationContribution { token: "t".into() });
        let error = parse_manifest(json_for(&m).as_bytes()).unwrap_err();
        assert_eq!(error.code, ErrorCode::Permission);
        assert!(
            error
                .message
                .contains("decorations contributions require editor.decorations")
        );
    }

    #[test]
    fn implied_capability_missing_is_refused() {
        let error = manifest(&[Capability::EditorDiagnostics])
            .validate()
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Permission);
        assert!(error.message.contains("requires editor.read"));
    }

    #[test]
    fn unknown_keys_are_refused() {
        let text = r#"{"name":"ext.acme.todo","version":"1.2.0","api":"^1","capabilities":[],"permissions":"none","network":true}"#;
        assert_eq!(
            parse_manifest(text.as_bytes()).unwrap_err().code,
            ErrorCode::Parse
        );
    }

    #[test]
    fn duplicate_capabilities_are_refused() {
        let text = r#"{"name":"ext.acme.todo","version":"1.2.0","api":"^1","capabilities":["ui.status","ui.status"],"permissions":"none"}"#;
        assert_eq!(
            parse_manifest(text.as_bytes()).unwrap_err().code,
            ErrorCode::Parse
        );
        let text = r#"{"name":"ext.acme.todo","version":"1.2.0","api":"^1","capabilities":["editor.read","documents.read"],"permissions":"none"}"#;
        assert!(parse_manifest(text.as_bytes()).is_err());
    }

    #[test]
    fn duplicate_struct_keys_are_refused() {
        let text = r#"{"name":"ext.acme.todo","name":"ext.other.todo","version":"1.2.0","api":"^1","capabilities":[],"permissions":"none"}"#;
        assert!(parse_manifest(text.as_bytes()).is_err());
    }

    #[test]
    fn wrong_api_permissions_and_names_are_refused() {
        for text in [
            r#"{"name":"ext.acme.todo","version":"1.2.0","api":"^2","capabilities":[],"permissions":"none"}"#,
            r#"{"name":"ext.acme.todo","version":"1.2.0","api":"^1","capabilities":[],"permissions":"full"}"#,
            r#"{"name":"acme.todo","version":"1.2.0","api":"^1","capabilities":[],"permissions":"none"}"#,
            r#"{"name":"ext.todo","version":"1.2.0","api":"^1","capabilities":[],"permissions":"none"}"#,
            r#"{"name":"ext.acme..todo","version":"1.2.0","api":"^1","capabilities":[],"permissions":"none"}"#,
            r#"{"name":"ext.acme.todo","version":"1.2","api":"^1","capabilities":[],"permissions":"none"}"#,
            r#"{"name":"ext.acme.todo","version":"01.2.0","api":"^1","capabilities":[],"permissions":"none"}"#,
        ] {
            assert_eq!(
                parse_manifest(text.as_bytes()).unwrap_err().code,
                ErrorCode::Parse,
                "{text}"
            );
        }
    }

    #[test]
    fn depth_string_and_size_caps() {
        let deep = "{\"name\":\"ext.acme.todo\",\"version\":\"1.2.0\",\"api\":\"^1\",\"capabilities\":[],\"permissions\":\"none\",\"contributions\":{\"commands\":[{\"id\":\"a\",\"title\":\"x";
        assert!(parse_manifest(deep.as_bytes()).is_err());
        let nested = format!("{}{}", "[".repeat(20), "]".repeat(20));
        assert_eq!(
            check_json(&serde_json::from_str(&nested).unwrap())
                .unwrap_err()
                .code,
            ErrorCode::Parse
        );
        assert_eq!(check_json(&serde_json::json!({"a": {"b": {"c": {"d": {"e": {"f": {"g": {"h": {"i": {"j": {"k": {"l": {"m": {"n": {"o": {"p": {"q": 1}}}}}}}}}}}}}}}}})).unwrap_err().code, ErrorCode::Parse);
        assert_eq!(check_json(&serde_json::json!(1)).unwrap(), ());
        let long = "x".repeat(MAX_STRING_BYTES + 1);
        assert!(check_json(&Value::String(long)).is_err());
        let big = format!(
            "{{\"name\":\"ext.acme.todo\",\"version\":\"1.2.0\",\"api\":\"^1\",\"capabilities\":[],\"permissions\":\"none\",\"contributions\":{{\"status\":[{{\"id\":\"a\",\"text\":\"{}\"}}]}}}}",
            "y".repeat(MAX_STRING_BYTES + 1)
        );
        assert!(parse_manifest(big.as_bytes()).is_err());
        let mut oversized = "{\"name\":\"ext.acme.todo\",\"version\":\"1.2.0\",\"api\":\"^1\",\"capabilities\":[],\"permissions\":\"none\"}".to_owned();
        while oversized.len() <= MAX_MANIFEST_BYTES {
            oversized.push(' ');
        }
        assert!(oversized.len() > MAX_MANIFEST_BYTES);
        assert_eq!(
            parse_manifest(oversized.as_bytes()).unwrap_err().code,
            ErrorCode::Parse
        );
        assert!(parse_manifest(b"\xff\xfe").is_err());
        assert!(parse_manifest(b"").is_err());
        assert!(parse_manifest(b"null").is_err());
    }

    #[test]
    fn never_panics_on_noise() {
        let noise: &[&str] = &[
            "[",
            "{",
            "\"",
            "1e999",
            "-0",
            "tru",
            "[]",
            "{}",
            "{\"capabilities\":null}",
            "{\"contributions\":null}",
        ];
        for text in noise {
            let _ = parse_manifest(text.as_bytes());
        }
    }
}
