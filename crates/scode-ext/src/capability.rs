//! The capability algebra: which capability codes exist, when a grant set matches a request,
//! and which fields of a host-pushed event an extension may see.
//!
//! Ported from darkline `crates/plugins/src/{manifest,lib,protocol}.rs` (MIT OR Apache-2.0):
//! exact-match authorization (no over-grant, no under-grant), implied capabilities as a manifest
//! error, contributions that require their capability, and inbound redaction of host events
//! before they cross the boundary. The code set is scode's own (`docs/prd/070-extensions.md` §4),
//! not darkline's PDF codes.

use std::collections::BTreeMap;

use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A capability a `scode.json` manifest may request. Deny by default; a host grants exactly the
/// requested set (`docs/prd/070-extensions.md` §4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Capability {
    /// `editor.read`: document text, uri, language id and revision.
    #[serde(rename = "editor.read")]
    EditorRead,
    /// `editor.decorations`: set and clear decoration ranges.
    #[serde(rename = "editor.decorations")]
    EditorDecorations,
    /// `editor.diagnostics`: publish and clear diagnostics.
    #[serde(rename = "editor.diagnostics")]
    EditorDiagnostics,
    /// `fs.read`: find, list and read workspace files inside granted roots.
    #[serde(rename = "fs.read")]
    FsRead,
    /// `config.read`: read configuration values.
    #[serde(rename = "config.read")]
    ConfigRead,
    /// `ui.status`: create, update and dispose status-bar items.
    #[serde(rename = "ui.status")]
    UiStatus,
    /// `ui.output`: create and append to output channels.
    #[serde(rename = "ui.output")]
    UiOutput,
    /// `documents.read`: the namespace spelling of [`Capability::EditorRead`], kept so packages
    /// written against the §4 table's `documents` row keep their grant.
    #[serde(rename = "documents.read")]
    LegacyEditorRead,
}

impl Capability {
    /// Every code in the PRD §4 order, legacy spelling last.
    pub const ALL: [Capability; 8] = [
        Capability::EditorRead,
        Capability::EditorDecorations,
        Capability::EditorDiagnostics,
        Capability::FsRead,
        Capability::ConfigRead,
        Capability::UiStatus,
        Capability::UiOutput,
        Capability::LegacyEditorRead,
    ];

    /// Stable wire and display code.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Capability::EditorRead => "editor.read",
            Capability::EditorDecorations => "editor.decorations",
            Capability::EditorDiagnostics => "editor.diagnostics",
            Capability::FsRead => "fs.read",
            Capability::ConfigRead => "config.read",
            Capability::UiStatus => "ui.status",
            Capability::UiOutput => "ui.output",
            Capability::LegacyEditorRead => "documents.read",
        }
    }

    /// The canonical code: the legacy `documents.read` spelling folds into `editor.read`.
    #[must_use]
    pub const fn canonical(self) -> Capability {
        match self {
            Capability::LegacyEditorRead => Capability::EditorRead,
            other => other,
        }
    }

    /// The capability this one cannot work without, if any. A manifest that requests `self`
    /// without it is refused (`crate::manifest`).
    #[must_use]
    pub const fn implies(self) -> Option<Capability> {
        match self {
            Capability::EditorDecorations | Capability::EditorDiagnostics => {
                Some(Capability::EditorRead)
            }
            _ => None,
        }
    }

    /// Parses a wire code; unknown codes are `E_PARSE`.
    pub fn parse(code: &str) -> ScodeResult<Capability> {
        Capability::ALL
            .into_iter()
            .find(|capability| capability.code() == code)
            .ok_or_else(|| ScodeError::new(ErrorCode::Parse, format!("unknown capability: {code}")))
    }
}

impl std::fmt::Display for Capability {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

/// Whether `grants` covers `capability`, folding the legacy spelling.
#[must_use]
pub fn has(grants: &[Capability], capability: Capability) -> bool {
    let wanted = capability.canonical();
    grants.iter().any(|grant| grant.canonical() == wanted)
}

fn duplicates(capabilities: &[Capability]) -> bool {
    let mut canonical: Vec<Capability> = capabilities.iter().map(|c| c.canonical()).collect();
    canonical.sort_unstable();
    canonical.windows(2).any(|pair| pair[0] == pair[1])
}

/// Refuses a list that repeats a code (after legacy folding) or carries both spellings.
pub fn check_distinct(capabilities: &[Capability], what: &str) -> ScodeResult<()> {
    if duplicates(capabilities) {
        return Err(ScodeError::new(
            ErrorCode::Parse,
            format!("duplicate capability in {what}"),
        ));
    }
    Ok(())
}

/// Whether every requested capability is present in `grants`.
fn covers(requested: &[Capability], granted: &[Capability]) -> bool {
    requested.iter().all(|capability| has(granted, *capability))
}

/// Authorizes an extension: `granted` must equal `requested` as a set, after legacy folding.
/// A grant the extension did not ask for is as much an error as a missing one: the host never
/// hands out more than was consented to, and enabling grants every requested code at once.
/// Both lists must be free of duplicates.
pub fn authorize(requested: &[Capability], granted: &[Capability]) -> ScodeResult<()> {
    check_distinct(requested, "request")?;
    check_distinct(granted, "grants")?;
    if !covers(requested, granted) {
        return Err(ScodeError::new(
            ErrorCode::Permission,
            "a requested capability is not granted",
        ));
    }
    if !covers(granted, requested) {
        return Err(ScodeError::new(
            ErrorCode::Permission,
            "a grant was never requested (over-grant)",
        ));
    }
    Ok(())
}

/// The kind of host-pushed event (`docs/prd/070-extensions.md` §4 `events` row plus the
/// document lifecycle).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EventKind {
    /// The extension is being activated.
    Activate,
    /// A document was opened.
    DocumentOpen,
    /// A document changed.
    DocumentChange,
    /// A document was saved.
    DocumentSave,
    /// A document was closed.
    DocumentClose,
    /// A contributed command was invoked.
    Command,
    /// Configuration changed.
    ConfigChange,
    /// A workspace file changed.
    FileChange,
}

impl EventKind {
    /// Every event kind.
    pub const ALL: [EventKind; 8] = [
        EventKind::Activate,
        EventKind::DocumentOpen,
        EventKind::DocumentChange,
        EventKind::DocumentSave,
        EventKind::DocumentClose,
        EventKind::Command,
        EventKind::ConfigChange,
        EventKind::FileChange,
    ];

    /// The wire name (`"document-open"`).
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            EventKind::Activate => "activate",
            EventKind::DocumentOpen => "document-open",
            EventKind::DocumentChange => "document-change",
            EventKind::DocumentSave => "document-save",
            EventKind::DocumentClose => "document-close",
            EventKind::Command => "command",
            EventKind::ConfigChange => "config-change",
            EventKind::FileChange => "file-change",
        }
    }

    /// Parses a wire name; unknown names are `E_PARSE`.
    pub fn parse(code: &str) -> ScodeResult<EventKind> {
        EventKind::ALL
            .into_iter()
            .find(|kind| kind.code() == code)
            .ok_or_else(|| ScodeError::new(ErrorCode::Parse, format!("unknown event kind: {code}")))
    }
}

impl std::fmt::Display for EventKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

/// The capability an event field belongs to. Fields not listed are never delivered: a new key
/// is redacted until someone writes it down here with the capability that covers it.
#[must_use]
pub fn field_capability(key: &str) -> Option<Capability> {
    match key {
        "uri" | "language-id" | "revision" | "text" => Some(Capability::EditorRead),
        "files" => Some(Capability::FsRead),
        "config" => Some(Capability::ConfigRead),
        "command-id" | "args" => None,
        _ => None,
    }
}

/// Whether a field is public (delivered with no capability at all).
#[must_use]
pub fn is_public_field(key: &str) -> bool {
    matches!(key, "command-id" | "args")
}

/// A host event on its way to an extension: a kind and a flat map of named fields.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Event {
    /// What happened.
    pub kind: EventKind,
    /// Named fields; every key is governed by [`field_capability`].
    pub fields: BTreeMap<String, Value>,
}

impl Event {
    /// A new event of `kind` with no fields.
    #[must_use]
    pub fn new(kind: EventKind) -> Event {
        Event {
            kind,
            fields: BTreeMap::new(),
        }
    }

    /// Adds a field.
    #[must_use]
    pub fn with_field(mut self, key: &str, value: Value) -> Event {
        self.fields.insert(key.to_owned(), value);
        self
    }
}

/// Removes every field the extension's grants do not cover, in place. Returns the keys that
/// were removed. Runs before the event crosses into the extension, so an extension can never
/// see a document, a path or a setting it was not granted — whatever the host put in.
pub fn redact_event(event: &mut Event, grants: &[Capability]) -> Vec<String> {
    let mut removed = Vec::new();
    event.fields.retain(|key, _| {
        let keep = match field_capability(key) {
            Some(capability) => has(grants, capability),
            None => is_public_field(key),
        };
        if !keep {
            removed.push(key.clone());
        }
        keep
    });
    removed
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn grants(list: &[Capability]) -> Vec<Capability> {
        list.to_vec()
    }

    #[test]
    fn codes_round_trip() {
        for capability in Capability::ALL {
            assert_eq!(Capability::parse(capability.code()), Ok(capability));
            assert_eq!(
                serde_json::to_string(&capability).unwrap(),
                format!("\"{}\"", capability.code())
            );
        }
        assert_eq!(
            Capability::parse("network"),
            Err(ScodeError::new(
                ErrorCode::Parse,
                "unknown capability: network"
            ))
        );
    }

    #[test]
    fn exact_match_authorizes() {
        assert_eq!(
            authorize(
                &[Capability::EditorRead, Capability::UiStatus],
                &[Capability::UiStatus, Capability::EditorRead]
            ),
            Ok(())
        );
        assert_eq!(authorize(&[], &[]), Ok(()));
    }

    #[test]
    fn over_grant_is_an_error() {
        let error = authorize(
            &[Capability::EditorRead],
            &[Capability::EditorRead, Capability::UiOutput],
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::Permission);
        assert!(error.message.contains("over-grant"));
    }

    #[test]
    fn under_grant_is_an_error() {
        let error = authorize(
            &[Capability::EditorRead, Capability::FsRead],
            &[Capability::EditorRead],
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::Permission);
        assert!(!error.message.contains("over-grant"));
    }

    #[test]
    fn duplicates_on_either_side_are_an_error() {
        assert_eq!(
            authorize(
                &[Capability::EditorRead, Capability::EditorRead],
                &[Capability::EditorRead]
            )
            .unwrap_err()
            .code,
            ErrorCode::Parse
        );
        assert_eq!(
            authorize(
                &[Capability::EditorRead],
                &[Capability::EditorRead, Capability::EditorRead]
            )
            .unwrap_err()
            .code,
            ErrorCode::Parse
        );
    }

    #[test]
    fn legacy_spelling_folds() {
        assert!(has(&[Capability::LegacyEditorRead], Capability::EditorRead));
        assert!(has(&[Capability::EditorRead], Capability::LegacyEditorRead));
        assert_eq!(
            authorize(&[Capability::LegacyEditorRead], &[Capability::EditorRead]),
            Ok(())
        );
        assert_eq!(
            authorize(
                &[Capability::LegacyEditorRead],
                &[Capability::EditorRead, Capability::LegacyEditorRead]
            )
            .unwrap_err()
            .code,
            ErrorCode::Parse
        );
        assert_eq!(
            Capability::LegacyEditorRead.canonical(),
            Capability::EditorRead
        );
    }

    #[test]
    fn implications_table() {
        assert_eq!(
            Capability::EditorDecorations.implies(),
            Some(Capability::EditorRead)
        );
        assert_eq!(
            Capability::EditorDiagnostics.implies(),
            Some(Capability::EditorRead)
        );
        assert_eq!(Capability::EditorRead.implies(), None);
        assert_eq!(Capability::FsRead.implies(), None);
    }

    fn document_event() -> Event {
        Event::new(EventKind::DocumentChange)
            .with_field("uri", json!("file:///a.rs"))
            .with_field("language-id", json!("rust"))
            .with_field("revision", json!(7))
            .with_field("text", json!("fn main() {}"))
    }

    #[test]
    fn redaction_strips_document_fields_without_editor_read() {
        let mut event = document_event();
        let removed = redact_event(&mut event, &grants(&[Capability::UiStatus]));
        assert_eq!(removed, vec!["language-id", "revision", "text", "uri"]);
        assert!(event.fields.is_empty());
    }

    #[test]
    fn redaction_keeps_document_fields_with_editor_read() {
        let mut event = document_event();
        let removed = redact_event(&mut event, &grants(&[Capability::LegacyEditorRead]));
        assert!(removed.is_empty());
        assert_eq!(event.fields.len(), 4);
    }

    #[test]
    fn redaction_one_case_per_event_kind() {
        let all = grants(&[
            Capability::EditorRead,
            Capability::FsRead,
            Capability::ConfigRead,
        ]);
        type Case<'a> = (EventKind, Vec<&'a str>, Vec<&'a str>, Vec<Capability>);
        let cases: Vec<Case<'_>> = vec![
            (EventKind::Activate, vec![], vec![], vec![]),
            (
                EventKind::DocumentOpen,
                vec!["uri", "text"],
                vec!["text", "uri"],
                vec![],
            ),
            (
                EventKind::DocumentChange,
                vec!["uri", "text"],
                vec![],
                vec![Capability::EditorRead],
            ),
            (
                EventKind::DocumentSave,
                vec!["uri"],
                vec![],
                vec![Capability::EditorRead],
            ),
            (EventKind::DocumentClose, vec!["uri"], vec!["uri"], vec![]),
            (
                EventKind::Command,
                vec!["command-id", "args"],
                vec![],
                vec![],
            ),
            (
                EventKind::ConfigChange,
                vec!["config"],
                vec![],
                vec![Capability::ConfigRead],
            ),
            (
                EventKind::FileChange,
                vec!["files"],
                vec!["files"],
                vec![Capability::EditorRead],
            ),
        ];
        for (kind, keys, expect_removed, grant_set) in cases {
            let mut event = Event::new(kind);
            for key in &keys {
                event = event.with_field(key, json!("x"));
            }
            let removed = redact_event(&mut event, &grant_set);
            assert_eq!(removed, expect_removed, "{kind}");
            if expect_removed.is_empty() {
                let mut full = event.clone();
                assert!(redact_event(&mut full, &all).is_empty(), "{kind}");
            }
        }
    }

    #[test]
    fn unknown_fields_are_redacted_even_with_every_grant() {
        let mut event = Event::new(EventKind::Command).with_field("home-dir", json!("/x"));
        assert_eq!(redact_event(&mut event, &Capability::ALL), vec!["home-dir"]);
    }
}
