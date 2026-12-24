#![forbid(unsafe_code)]

//! Typed P0 feature wrappers' data conversions, the TLA Apply
//! guard (apply_response), and workspace-edit planning
//! (060 sections 6-7). Server responses arrive as lsp-types and
//! leave as the small typed structs here; serde_json::Value
//! appears only in CommandOut::arguments (opaque by spec).
//! apply_response enforces
//! responded_at == client_rev && !cancelled, else E_CANCELLED.

use crate::positions::{
    PositionEncoding, encoded_range_to_line_col_range, lsp_range_to_line_col_range,
};
use parking_lot::Mutex;
use scode_doc::DocCoords;
use scode_proto::{
    ErrorCode, LineColRange, RequestId, Revision, ScodeError, ScodeResult, TextEdit, Utf16Range,
};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Metadata captured when a request was issued and checked when
/// its response is applied (TLA LspSync Apply/DropLate).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResponseMeta {
    /// Client request identifier.
    pub request_id: RequestId,
    /// Client revision the request was issued for.
    pub responded_at: Revision,
    /// Client revision right now (at apply time).
    pub client_rev: Revision,
    /// Whether the request was cancelled.
    pub cancelled: bool,
    /// Whether the document was closed meanwhile.
    pub doc_closed: bool,
    /// Whether the request is still in flight (TLA Apply
    /// requires inflight; Close clears it). Real Pending values
    /// carry true until resolved; cancellation is separate.
    pub inflight: bool,
}

/// Applies a response only when it answers the current revision
/// and was never cancelled. Stale or cancelled responses are
/// dropped as E_CANCELLED (never partially applied).
pub fn apply_response(meta: &ResponseMeta) -> ScodeResult<()> {
    if meta.cancelled {
        return Err(ScodeError::cancelled()
            .with_detail(format!("request {} was cancelled", meta.request_id)));
    }
    if !meta.inflight {
        return Err(ScodeError::cancelled().with_detail(format!(
            "request {} is no longer in flight",
            meta.request_id
        )));
    }
    if meta.doc_closed {
        return Err(ScodeError::cancelled().with_detail(format!(
            "request {} answered for a closed document",
            meta.request_id
        )));
    }
    if meta.responded_at != meta.client_rev {
        return Err(ScodeError::cancelled().with_detail(format!(
            "stale response for {}: answered at {}, current {}",
            meta.request_id, meta.responded_at, meta.client_rev
        )));
    }
    Ok(())
}

/// Diagnostic tag mapped from LSP tags.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DiagnosticTagOut {
    /// Unnecessary code.
    Unnecessary,
    /// Deprecated code.
    Deprecated,
}

/// Related diagnostic information location and message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelatedInformationOut {
    /// Related target URI.
    pub uri: String,
    /// Related range in editor (utf-16) coordinates.
    pub range: LineColRange,
    /// Related message.
    pub message: String,
}

/// One typed diagnostic (060 diagnostics budget path).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiagnosticOut {
    /// Range in editor (utf-16) coordinates.
    pub range: LineColRange,
    /// LSP severity number: 1 error, 2 warning, 3 info, 4 hint.
    pub severity: u8,
    /// Diagnostic message (plain text from the server).
    pub message: Box<str>,
    /// Originating server/tool name when present.
    pub source: Option<Box<str>>,
    /// Diagnostic code rendered as text when present.
    pub code: Option<Box<str>>,
    /// LSP diagnostic tags (unnecessary/deprecated).
    pub tags: Vec<DiagnosticTagOut>,
    /// Related information entries with convertible ranges.
    pub related: Vec<RelatedInformationOut>,
}

/// Version filter for publishDiagnostics: a push older than the
/// version the server last acknowledged for the document is
/// dropped (060 section 6 diagnostics).
#[must_use]
pub fn diagnostics_accepted(params_version: Option<i32>, server_version: i32) -> bool {
    match params_version {
        None => true,
        Some(v) => v >= server_version,
    }
}

/// Converts lsp-types diagnostics to typed output. With coords,
/// ranges convert per negotiated encoding; without a mirrored
/// document diagnostics are dropped (F7: no bound exists to
/// validate a server range against).
pub fn convert_diagnostics(
    params: lsp_types::PublishDiagnosticsParams,
    coords: Option<&DocCoords>,
    enc: PositionEncoding,
) -> Vec<DiagnosticOut> {
    let mut out = Vec::with_capacity(params.diagnostics.len());
    for d in params.diagnostics {
        // M1/F7: an unconvertible (out-of-bounds or inverted)
        // server range drops the diagnostic instead of
        // fabricating an unchecked range. Without a mirrored
        // document there is no bound to validate against, so
        // unmirrored diagnostics are dropped too (the server
        // reader counts them via total - kept, drop-with-count);
        // ordered u32::MAX garbage is never kept.
        let range = match coords {
            Some(c) => match lsp_range_to_line_col_range(&d.range, c, enc) {
                Ok(v) => v,
                Err(_) => continue,
            },
            None => continue,
        };
        let severity = d.severity.map_or(1, |s| match s {
            lsp_types::DiagnosticSeverity::ERROR => 1,
            lsp_types::DiagnosticSeverity::WARNING => 2,
            lsp_types::DiagnosticSeverity::INFORMATION => 3,
            lsp_types::DiagnosticSeverity::HINT => 4,
            _ => 1,
        });
        let code = d.code.map(|c| match c {
            lsp_types::NumberOrString::Number(n) => n.to_string().into_boxed_str(),
            lsp_types::NumberOrString::String(s) => s.into_boxed_str(),
        });
        let tags = d
            .tags
            .unwrap_or_default()
            .into_iter()
            .filter_map(|tag| match tag {
                lsp_types::DiagnosticTag::UNNECESSARY => Some(DiagnosticTagOut::Unnecessary),
                lsp_types::DiagnosticTag::DEPRECATED => Some(DiagnosticTagOut::Deprecated),
                _ => None,
            })
            .collect();
        let related = d
            .related_information
            .unwrap_or_default()
            .into_iter()
            .filter_map(|info| {
                let c = coords?;
                let range = lsp_range_to_line_col_range(&info.location.range, c, enc).ok()?;
                Some(RelatedInformationOut {
                    uri: info.location.uri.as_str().to_string(),
                    range,
                    message: info.message,
                })
            })
            .collect();
        out.push(DiagnosticOut {
            range,
            severity,
            message: d.message.into_boxed_str(),
            source: d.source.map(|s| s.into_boxed_str()),
            code,
            tags,
            related,
        });
    }
    out
}

/// Parses one publishDiagnostics frame body. Used by the
/// diagnostics bench (5k batch budget) and internally by the
/// reader dispatch. Server bytes are untrusted: parse failures
/// are E_PARSE, never panics.
pub fn parse_publish_diagnostics(body: &[u8]) -> ScodeResult<lsp_types::PublishDiagnosticsParams> {
    serde_json::from_slice(body).map_err(|e| {
        ScodeError::new(
            ErrorCode::Parse,
            format!("publishDiagnostics parse failed: {e}"),
        )
    })
}

/// Typed direct decode of a whole publishDiagnostics JSON-RPC
/// frame body (opt #1): ONE deserialisation straight into
/// PublishDiagnosticsParams, skipping the serde_json::Value tree,
/// the params clone, and from_value. Returns Ok(Some(params))
/// only for a well-formed publishDiagnostics envelope; Ok(None)
/// when the method is something else; Err(E_PARSE) when the
/// envelope does not parse as this shape (callers gate on the
/// method substring and fall back to generic parsing).
pub fn parse_publish_diagnostics_envelope(
    body: &[u8],
) -> ScodeResult<Option<lsp_types::PublishDiagnosticsParams>> {
    #[derive(serde::Deserialize)]
    struct DiagEnvelope {
        method: String,
        params: lsp_types::PublishDiagnosticsParams,
    }
    let env: DiagEnvelope = serde_json::from_slice(body).map_err(|e| {
        ScodeError::new(
            ErrorCode::Parse,
            format!("publishDiagnostics envelope parse failed: {e}"),
        )
    })?;
    if env.method != "textDocument/publishDiagnostics" {
        return Ok(None);
    }
    Ok(Some(env.params))
}

/// One completion item, mapped for the editor surface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompletionItemOut {
    /// Insert label.
    pub label: Box<str>,
    /// LSP completion item kind number, when present.
    pub kind: Option<u32>,
    /// Detail text (signature-ish summary).
    pub detail: Option<Box<str>>,
    /// Documentation text (markdown rendered by the UI layer).
    pub documentation: Option<Box<str>>,
    /// Insert text when distinct from the label.
    pub insert_text: Option<Box<str>>,
    /// `additionalTextEdits` converted to UTF-16 edits;
    /// unconvertible edits are dropped, never fabricated.
    pub additional_text_edits: Vec<TextEdit>,
    /// `filterText` when provided by the server.
    pub filter_text: Option<String>,
    /// `sortText` when provided by the server.
    pub sort_text: Option<String>,
    /// UTF-16 range from the item's `textEdit`, when convertible.
    pub range: Option<Utf16Range>,
}

/// Completion result: items plus the list-level
/// `isIncomplete` flag (re-request on the next keystroke).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompletionOut {
    /// Completion items.
    pub items: Vec<CompletionItemOut>,
    /// Server `isIncomplete`: the list is stale, recompute.
    pub is_incomplete: bool,
}

/// `prepareRename` result in editor coordinates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrepareRenameOut {
    /// Range of the symbol at the cursor.
    pub range: LineColRange,
    /// Placeholder name from the server, when sent.
    pub placeholder: Option<Box<str>>,
}

pub(crate) fn convert_completion(
    resp: lsp_types::CompletionResponse,
    coords: Option<&DocCoords>,
    enc: PositionEncoding,
) -> CompletionOut {
    let (raw_items, is_incomplete): (Vec<lsp_types::CompletionItem>, bool) = match resp {
        lsp_types::CompletionResponse::Array(a) => (a, false),
        lsp_types::CompletionResponse::List(l) => (l.items, l.is_incomplete),
    };
    let items = raw_items
        .into_iter()
        .map(|it| {
            let additional_text_edits = it
                .additional_text_edits
                .unwrap_or_default()
                .into_iter()
                .filter_map(|edit| {
                    let c = coords?;
                    let range = lsp_range_to_line_col_range(&edit.range, c, enc).ok()?;
                    Some(TextEdit {
                        start_utf16: c.line_col_to_utf16(range.start).ok()?,
                        end_utf16: c.line_col_to_utf16(range.end).ok()?,
                        new_text: edit.new_text.into(),
                    })
                })
                .collect();
            let range = it.text_edit.as_ref().and_then(|edit| {
                let c = coords?;
                let raw = match edit {
                    lsp_types::CompletionTextEdit::Edit(te) => &te.range,
                    lsp_types::CompletionTextEdit::InsertAndReplace(ir) => &ir.replace,
                };
                let lc = lsp_range_to_line_col_range(raw, c, enc).ok()?;
                let start = c.line_col_to_utf16(lc.start).ok()?;
                let end = c.line_col_to_utf16(lc.end).ok()?;
                Some(Utf16Range { start, end })
            });
            CompletionItemOut {
                label: it.label.into_boxed_str(),
                kind: it.kind.map(|k| match serde_json::to_value(k) {
                    Ok(serde_json::Value::Number(n)) => match n.as_u64() {
                        Some(v) => v as u32,
                        None => 0,
                    },
                    _ => 0,
                }),
                detail: it.detail.map(|s| s.into_boxed_str()),
                documentation: it.documentation.map(|d| match d {
                    lsp_types::Documentation::String(s) => s.into_boxed_str(),
                    lsp_types::Documentation::MarkupContent(m) => m.value.into_boxed_str(),
                }),
                insert_text: it.insert_text.map(|s| s.into_boxed_str()),
                additional_text_edits,
                filter_text: it.filter_text,
                sort_text: it.sort_text,
                range,
            }
        })
        .collect();
    CompletionOut {
        items,
        is_incomplete,
    }
}

/// Hover result: rendered markdown text plus optional range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HoverOut {
    /// Contents as markdown/plain text.
    pub text: Box<str>,
    /// Range the hover applies to, editor coordinates.
    pub range: Option<LineColRange>,
}

pub(crate) fn convert_hover(
    hover: &lsp_types::Hover,
    coords: Option<&DocCoords>,
    enc: PositionEncoding,
) -> HoverOut {
    let text: Box<str> = match &hover.contents {
        lsp_types::HoverContents::Scalar(s) => match s {
            lsp_types::MarkedString::String(t) => t.clone().into_boxed_str(),
            lsp_types::MarkedString::LanguageString(ls) => ls.value.clone().into_boxed_str(),
        },
        lsp_types::HoverContents::Markup(m) => m.value.clone().into_boxed_str(),
        lsp_types::HoverContents::Array(parts) => {
            let mut joined = String::new();
            for (i, p) in parts.iter().enumerate() {
                if i > 0 {
                    joined.push_str("\n\n");
                }
                match p {
                    lsp_types::MarkedString::String(t) => joined.push_str(t),
                    lsp_types::MarkedString::LanguageString(ls) => joined.push_str(&ls.value),
                }
            }
            joined.into_boxed_str()
        }
    };
    // M1/F7: unconvertible ranges drop the range, not
    // fabricated; without a mirror there is no bound to
    // validate against, so the range is dropped (text kept).
    let range = hover.range.as_ref().and_then(|r| match coords {
        Some(c) => lsp_range_to_line_col_range(r, c, enc).ok(),
        None => None,
    });
    HoverOut { text, range }
}

/// A definition/reference location. The URI is validated against
/// the workspace policy by the client before use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocationOut {
    /// Target URI as sent by the server.
    pub uri: Box<str>,
    /// Target range, editor coordinates when convertible.
    pub range: LineColRange,
}

/// One LSP command payload (060 section 6: commands are executed
/// only when the server declares them; the bridge executes, never
/// a shell). Arguments are opaque JSON by the LSP specification —
/// the one place `serde_json::Value` appears in this API.
#[derive(Clone, Debug, PartialEq)]
pub struct CommandOut {
    /// Menu title.
    pub title: Box<str>,
    /// Command identifier the bridge dispatches on.
    pub command: Box<str>,
    /// Opaque JSON arguments.
    pub arguments: Vec<serde_json::Value>,
}

/// One code action offered by the server.
#[derive(Clone, Debug, PartialEq)]
pub struct CodeActionOut {
    /// Menu title.
    pub title: Box<str>,
    /// Action kind (quickfix, source.*, or custom).
    pub kind: Option<Box<str>>,
    /// Validated workspace-edit plan the action carries, when it
    /// carries one (W14 task 1; `None` for command-only actions).
    pub edit: Option<ApplyPlan>,
    /// Command the action invokes, when it carries one.
    pub command: Option<CommandOut>,
}

/// One text edit inside a workspace edit, editor coordinates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IncomingTextEdit {
    /// Replaced range.
    pub range: LineColRange,
    /// Replacement text.
    pub new_text: Box<str>,
}

/// One operation of an incoming workspace edit, already converted
/// to editor coordinates by the caller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IncomingEditOp {
    /// Versioned text edits to one document.
    Text {
        /// Document URI.
        uri: Box<str>,
        /// Expected server-side version, when the edit carries one.
        version: Option<i32>,
        /// Edits in any order (planned descending). Ranges are
        /// editor (utf-16) coordinates when `position_encoding`
        /// is Utf16, otherwise raw server columns in that
        /// encoding, resolved against the file at apply time.
        edits: Vec<IncomingTextEdit>,
        /// Encoding of `edits` ranges.
        position_encoding: PositionEncoding,
    },
    /// Create a new file.
    Create {
        /// New file URI.
        uri: Box<str>,
    },
    /// Rename a file.
    Rename {
        /// Old URI.
        old_uri: Box<str>,
        /// New URI.
        new_uri: Box<str>,
    },
    /// Delete a file.
    Delete {
        /// File URI.
        uri: Box<str>,
    },
}

/// File operations needed to execute a plan. The real workspace
/// layer implements this later; MemoryFileOps serves tests.
pub trait FileOps: Send + Sync {
    /// Current version of a document/file, when known. Mirrored
    /// open docs map client revision to LSP version by the caller
    /// registering that mapping; MemoryFileOps stores versions.
    fn version_of(&self, uri: &str) -> ScodeResult<Option<i32>>;
    /// Reads current text for one URI.
    fn read_text(&self, uri: &str) -> ScodeResult<String>;
    /// Writes (replaces) text for one URI.
    fn write_text(&self, uri: &str, text: &str) -> ScodeResult<()>;
    /// Creates an empty file; E_CONFLICT when it already exists.
    fn create_file(&self, uri: &str) -> ScodeResult<()>;
    /// Renames a file.
    fn rename_file(&self, old_uri: &str, new_uri: &str) -> ScodeResult<()>;
    /// Deletes a file.
    fn delete_file(&self, uri: &str) -> ScodeResult<()>;
}

/// In-memory FileOps for tests and planning checks.
pub struct MemoryFileOps {
    files: Mutex<HashMap<Box<str>, (i32, String)>>,
}

impl MemoryFileOps {
    /// Creates an empty store.
    #[must_use]
    pub fn new() -> Self {
        Self {
            files: Mutex::new(HashMap::new()),
        }
    }

    /// Inserts (or replaces) one file with its version.
    pub fn insert(&self, uri: &str, version: i32, text: &str) {
        self.files
            .lock()
            .insert(uri.into(), (version, text.to_string()));
    }

    /// Looks up (version, text) for tests.
    #[must_use]
    pub fn get(&self, uri: &str) -> Option<(i32, String)> {
        self.files.lock().get(uri).cloned()
    }
}

impl Default for MemoryFileOps {
    fn default() -> Self {
        Self::new()
    }
}

impl FileOps for MemoryFileOps {
    fn version_of(&self, uri: &str) -> ScodeResult<Option<i32>> {
        Ok(self.files.lock().get(uri).map(|(v, _)| *v))
    }

    fn read_text(&self, uri: &str) -> ScodeResult<String> {
        match self.files.lock().get(uri) {
            Some((_, t)) => Ok(t.clone()),
            None => Err(ScodeError::new(
                ErrorCode::NotFound,
                format!("no such file in memory store: {uri}"),
            )),
        }
    }

    fn write_text(&self, uri: &str, text: &str) -> ScodeResult<()> {
        let mut guard = self.files.lock();
        let entry = guard.entry(uri.into()).or_insert((0, String::new()));
        entry.1 = text.to_string();
        Ok(())
    }

    fn create_file(&self, uri: &str) -> ScodeResult<()> {
        let mut guard = self.files.lock();
        if guard.contains_key(uri) {
            return Err(ScodeError::conflict(format!("file already exists: {uri}")));
        }
        guard.insert(uri.into(), (0, String::new()));
        Ok(())
    }

    fn rename_file(&self, old_uri: &str, new_uri: &str) -> ScodeResult<()> {
        let mut guard = self.files.lock();
        // F2: refuse an existing target instead of silently
        // overwriting it (mirrors the real rename policy).
        if guard.contains_key(new_uri) {
            return Err(ScodeError::conflict(format!(
                "rename target already exists: {new_uri}"
            )));
        }
        match guard.remove(old_uri) {
            Some(v) => {
                guard.insert(new_uri.into(), v);
                Ok(())
            }
            None => Err(ScodeError::new(
                ErrorCode::NotFound,
                format!("rename source missing: {old_uri}"),
            )),
        }
    }

    fn delete_file(&self, uri: &str) -> ScodeResult<()> {
        match self.files.lock().remove(uri) {
            Some(_) => Ok(()),
            None => Err(ScodeError::new(
                ErrorCode::NotFound,
                format!("delete target missing: {uri}"),
            )),
        }
    }
}

/// Workspace containment policy for server-supplied paths
/// (110 section 5: canonicalise, workspace or allow-list only).
#[derive(Clone, Debug)]
pub struct PathPolicy {
    /// Canonical workspace roots.
    pub roots: Vec<PathBuf>,
    /// Extra canonical roots whose reads are allowed (e.g.
    /// dependency roots for definitions). Never writable.
    pub allowed_roots: Vec<PathBuf>,
}

impl PathPolicy {
    /// Builds a policy, canonicalising roots that exist.
    #[must_use]
    pub fn new(roots: Vec<PathBuf>, allowed_roots: Vec<PathBuf>) -> Self {
        let canon = |paths: Vec<PathBuf>| -> Vec<PathBuf> {
            paths
                .into_iter()
                .map(|p| match std::fs::canonicalize(&p) {
                    Ok(c) => c,
                    Err(_) => p,
                })
                .collect()
        };
        Self {
            roots: canon(roots),
            allowed_roots: canon(allowed_roots),
        }
    }

    /// Read containment: canonicalises path (parent-resolved for
    /// not-yet-existing files) and checks it against roots and
    /// allowed_roots. Outside paths are E_PERMISSION.
    pub fn canonical_inside(&self, path: &Path) -> ScodeResult<PathBuf> {
        let resolved = canonicalize_lenient(path)?;
        for root in self.roots.iter().chain(self.allowed_roots.iter()) {
            if resolved.starts_with(root) {
                return Ok(resolved);
            }
        }
        Err(ScodeError::new(
            ErrorCode::Permission,
            format!("path {} is outside the workspace", resolved.display()),
        ))
    }

    /// URI form of canonical_inside.
    pub fn canonical_inside_uri(&self, uri: &str) -> ScodeResult<PathBuf> {
        let path = uri_to_path(uri)?;
        self.canonical_inside(&path)
    }

    /// Write containment: only `roots`; `allowed_roots` are
    /// read-only.
    pub fn canonical_inside_for_write(&self, path: &Path) -> ScodeResult<PathBuf> {
        let resolved = canonicalize_lenient(path)?;
        if self.roots.iter().any(|root| resolved.starts_with(root)) {
            return Ok(resolved);
        }
        Err(ScodeError::new(
            ErrorCode::Permission,
            format!(
                "path {} is outside the writable workspace",
                resolved.display()
            ),
        ))
    }

    /// URI form of canonical_inside_for_write.
    pub fn canonical_inside_uri_for_write(&self, uri: &str) -> ScodeResult<PathBuf> {
        let path = uri_to_path(uri)?;
        self.canonical_inside_for_write(&path)
    }
}

/// Canonicalises an existing path, or parent + file name for a
/// path that does not exist yet (create-file targets). Untrusted
/// input: every step is checked, nothing panics.
pub fn canonicalize_lenient(path: &Path) -> ScodeResult<PathBuf> {
    if let Ok(c) = std::fs::canonicalize(path) {
        return Ok(c);
    }
    let Some(name) = path.file_name() else {
        return Err(ScodeError::new(
            ErrorCode::Parse,
            format!("path has no file name: {}", path.display()),
        ));
    };
    let parent: &Path = match path.parent() {
        Some(p) => p,
        None => Path::new("."),
    };
    let canon_parent = std::fs::canonicalize(parent).map_err(|e| {
        ScodeError::new(
            ErrorCode::NotFound,
            format!("parent of {}: {e}", path.display()),
        )
    })?;
    let mut out = canon_parent;
    out.push(name);
    Ok(out)
}

/// Converts a file URI from a server to a filesystem path.
/// Percent-decoding is checked; non-file schemes are E_PARSE.
pub fn uri_to_path(uri: &str) -> ScodeResult<PathBuf> {
    let rest = uri
        .strip_prefix("file://")
        .ok_or_else(|| ScodeError::new(ErrorCode::Parse, format!("non-file URI: {uri}")))?;
    // file:///path (empty host) or file://host/path (host ignored
    // on unix single-user; only empty/localhost accepted).
    let path_part = if let Some(stripped) = rest.strip_prefix('/') {
        let mut s = String::from("/");
        s.push_str(stripped);
        s
    } else if let Some(idx) = rest.find('/') {
        let host = &rest[..idx];
        if host == "localhost" {
            rest[idx..].to_string()
        } else {
            return Err(ScodeError::new(
                ErrorCode::Permission,
                format!("remote file URI host rejected: {host}"),
            ));
        }
    } else {
        return Err(ScodeError::new(
            ErrorCode::Parse,
            format!("file URI without path: {uri}"),
        ));
    };
    let decoded = percent_decode(&path_part)?;
    Ok(PathBuf::from(decoded))
}

/// Minimal percent-decoder for file URIs (checked arithmetic).
fn percent_decode(input: &str) -> ScodeResult<String> {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes.get(i).copied() {
            Some(b'%') => {
                let hi = bytes.get(i + 1).copied();
                let lo = bytes.get(i + 2).copied();
                match (hi, lo) {
                    (Some(h), Some(l)) => {
                        let hv = hex_val(h);
                        let lv = hex_val(l);
                        match (hv, lv) {
                            (Some(hv), Some(lv)) => {
                                out.push((hv << 4) | lv);
                                i += 3;
                            }
                            _ => {
                                return Err(ScodeError::new(
                                    ErrorCode::Parse,
                                    "invalid percent escape in URI",
                                ));
                            }
                        }
                    }
                    _ => {
                        return Err(ScodeError::new(
                            ErrorCode::Parse,
                            "truncated percent escape in URI",
                        ));
                    }
                }
            }
            Some(b) => {
                out.push(b);
                i += 1;
            }
            None => break,
        }
    }
    String::from_utf8(out)
        .map_err(|_| ScodeError::new(ErrorCode::Encoding, "URI path is not valid UTF-8"))
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Builds a file URI for a path (minimal percent-encoding: space,
/// #, %, ? and non-ASCII bytes). Used for initialize params and
/// tests.
#[must_use]
pub fn path_to_file_uri(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let mut out = String::from("file://");
    for &b in raw.as_bytes() {
        match b {
            b' ' | b'#' | b'%' | b'?' => {
                out.push_str(&format!("%{:02X}", b));
            }
            b if b >= 0x80 => {
                out.push_str(&format!("%{:02X}", b));
            }
            b => out.push(b as char),
        }
    }
    out
}

/// One validated operation in an ApplyPlan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlannedOp {
    /// Text edits for one file, sorted descending by start.
    Edit {
        /// File URI.
        uri: Box<str>,
        /// Expected version that was validated.
        version: Option<i32>,
        /// Edits, descending document order.
        edits_desc: Vec<IncomingTextEdit>,
        /// Encoding of `edits_desc` ranges: Utf16 for editor
        /// coordinates, else raw server columns for a file that
        /// was not mirrored when the plan was built.
        position_encoding: PositionEncoding,
    },
    /// Create an empty file.
    Create {
        /// File URI.
        uri: Box<str>,
    },
    /// Rename a file.
    Rename {
        /// Old URI.
        old_uri: Box<str>,
        /// New URI.
        new_uri: Box<str>,
    },
    /// Delete a file.
    Delete {
        /// File URI.
        uri: Box<str>,
    },
}

/// A fully validated workspace-edit application plan. Planning is
/// all-or-nothing: any version mismatch or outside-root path
/// fails here with E_CONFLICT/E_PERMISSION and nothing executes.
/// The operation list is private (L3): plans can only be built
/// through plan_workspace_edit / ApplyPlan::validated, so a
/// hand-built plan cannot skip version+path policy at plan time.
/// Execution re-validates versions (and paths, in the checked
/// variant) regardless.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApplyPlan {
    ops: Vec<PlannedOp>,
}

impl ApplyPlan {
    /// Validates ops against source+policy and builds a plan
    /// (same checks as plan_workspace_edit).
    pub fn validated(
        ops: &[IncomingEditOp],
        source: &dyn FileOps,
        policy: &PathPolicy,
    ) -> ScodeResult<Self> {
        plan_workspace_edit(ops, source, policy)
    }

    /// Operations in the order given (text edits internally
    /// descending per file).
    #[must_use]
    pub fn ops(&self) -> &[PlannedOp] {
        &self.ops
    }

    /// Number of operations in the plan.
    #[must_use]
    pub fn len(&self) -> usize {
        self.ops.len()
    }

    /// Whether the plan is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }
}

/// Claims a canonical path for one plan operation (L1): a
/// second claim is E_CONFLICT. Rename claims both sides.
/// The claim key is the canonical PathBuf from
/// policy.canonical_inside_uri (W13 L1), not the raw URI
/// string: execution canonicalizes each URI (percent-decoding,
/// localhost, dot segments, double slashes), so variant
/// spellings of one file must collide here exactly as they do
/// at execute time.
fn claim_plan_path(touched: &mut HashSet<PathBuf>, path: &Path) -> ScodeResult<()> {
    if !touched.insert(path.to_path_buf()) {
        return Err(ScodeError::conflict(format!(
            "path {} touched by multiple operations in one plan",
            path.display()
        )));
    }
    Ok(())
}

/// Validates every version and path, then builds the plan.
/// Text edits are sorted descending per file so application
/// cannot shift later ranges. Any canonical path touched by
/// more than one operation (rename counts both sides) is
/// E_CONFLICT (L1): phase-1 snapshots are pre-plan state, so
/// cross-op reuse would silently diverge from sequential
/// semantics. Claims compare canonical paths (W13 L1), so URI
/// spelling variants of one file collide as at execution.
pub fn plan_workspace_edit(
    ops: &[IncomingEditOp],
    source: &dyn FileOps,
    policy: &PathPolicy,
) -> ScodeResult<ApplyPlan> {
    let mut planned = Vec::with_capacity(ops.len());
    // F9/L1: at most one op may touch a canonical path per
    // plan. Two ops for the same path would each be computed
    // from the same phase-1 snapshot at execute time and the
    // first would be silently lost; overlapping ranges inside
    // one op are likewise ambiguous and are rejected here.
    let mut touched_paths: HashSet<PathBuf> = HashSet::new();
    for op in ops {
        match op {
            IncomingEditOp::Text {
                uri,
                version,
                edits,
                position_encoding,
            } => {
                let canon = policy.canonical_inside_uri_for_write(uri)?;
                claim_plan_path(&mut touched_paths, &canon)?;
                let mut ordered: Vec<&IncomingTextEdit> = edits.iter().collect();
                ordered.sort_by(|a, b| {
                    a.range
                        .start
                        .cmp(&b.range.start)
                        .then_with(|| a.range.end.cmp(&b.range.end))
                });
                for pair in ordered.windows(2) {
                    if let [prev, next] = pair
                        && next.range.start < prev.range.end
                    {
                        return Err(ScodeError::invalid_range(format!(
                            "overlapping text edits for {uri}: {:?} and {:?}",
                            prev.range, next.range
                        )));
                    }
                }
                if let Some(expected) = version {
                    let current = source.version_of(uri)?;
                    match current {
                        Some(cur) if cur == *expected => {}
                        Some(cur) => {
                            return Err(ScodeError::conflict(format!(
                                "version mismatch for {uri}: edit expects {expected}, current is {cur}"
                            )));
                        }
                        None => {
                            return Err(ScodeError::conflict(format!(
                                "versioned edit for unknown document {uri}"
                            )));
                        }
                    }
                }
                let mut desc = edits.clone();
                for e in &desc {
                    e.range.validate()?;
                }
                desc.sort_by(|a, b| {
                    b.range
                        .start
                        .cmp(&a.range.start)
                        .then_with(|| b.range.end.cmp(&a.range.end))
                });
                planned.push(PlannedOp::Edit {
                    uri: uri.clone(),
                    version: *version,
                    edits_desc: desc,
                    position_encoding: *position_encoding,
                });
            }
            IncomingEditOp::Create { uri } => {
                let canon = policy.canonical_inside_uri_for_write(uri)?;
                claim_plan_path(&mut touched_paths, &canon)?;
                planned.push(PlannedOp::Create { uri: uri.clone() });
            }
            IncomingEditOp::Rename { old_uri, new_uri } => {
                let canon_old = policy.canonical_inside_uri_for_write(old_uri)?;
                let canon_new = policy.canonical_inside_uri_for_write(new_uri)?;
                claim_plan_path(&mut touched_paths, &canon_old)?;
                claim_plan_path(&mut touched_paths, &canon_new)?;
                planned.push(PlannedOp::Rename {
                    old_uri: old_uri.clone(),
                    new_uri: new_uri.clone(),
                });
            }
            IncomingEditOp::Delete { uri } => {
                let canon = policy.canonical_inside_uri_for_write(uri)?;
                claim_plan_path(&mut touched_paths, &canon)?;
                planned.push(PlannedOp::Delete { uri: uri.clone() });
            }
        }
    }
    Ok(ApplyPlan { ops: planned })
}

/// One pre-validated operation ready to apply (H2 two-phase
/// execution: everything is validated and edit results are
/// computed before the first mutation).
enum PreparedOp {
    Edit {
        uri: Box<str>,
        result: String,
    },
    Create {
        uri: Box<str>,
    },
    Rename {
        old_uri: Box<str>,
        new_uri: Box<str>,
    },
    Delete {
        uri: Box<str>,
    },
}

fn snapshot_put(
    snapshots: &mut Vec<(Box<str>, Option<String>)>,
    uri: &str,
    original: Option<String>,
) {
    if !snapshots.iter().any(|(u, _)| u.as_ref() == uri) {
        snapshots.push((uri.into(), original));
    }
}

fn rollback_plan(
    ops: &dyn FileOps,
    snapshots: &[(Box<str>, Option<String>)],
    applied: &[PreparedOp],
) {
    // F2: undo renames first (in reverse application order),
    // then restore ONLY the uris touched by ops that were
    // actually applied. Restoring every snapshotted uri could
    // delete or overwrite files the plan never reached (e.g.
    // the pre-existing binary a failed Create targeted).
    // Best-effort: rollback errors are swallowed so the
    // original error surfaces.
    for prep in applied.iter().rev() {
        if let PreparedOp::Rename { old_uri, new_uri } = prep {
            let _ = ops.rename_file(new_uri, old_uri);
        }
    }
    let touches = |uri: &str| -> bool {
        applied.iter().any(|prep| match prep {
            PreparedOp::Edit { uri: u, .. } => u.as_ref() == uri,
            PreparedOp::Create { uri: u } => u.as_ref() == uri,
            PreparedOp::Rename { old_uri, new_uri } => {
                old_uri.as_ref() == uri || new_uri.as_ref() == uri
            }
            PreparedOp::Delete { uri: u } => u.as_ref() == uri,
        })
    };
    for (uri, original) in snapshots.iter().rev() {
        if !touches(uri.as_ref()) {
            continue;
        }
        match original {
            Some(text) => {
                let _ = ops.write_text(uri, text);
            }
            None => {
                let _ = ops.delete_file(uri);
            }
        }
    }
}

fn execute_plan_inner(
    plan: &ApplyPlan,
    ops: &dyn FileOps,
    policy: Option<&PathPolicy>,
) -> ScodeResult<()> {
    // Phase 1 (no mutations): re-validate versions and (when a
    // policy is supplied) paths against current state, snapshot
    // every touched uri, and compute all edit results. A stale
    // plantherefore fails here with nothing applied (H2).
    let mut prepared: Vec<PreparedOp> = Vec::with_capacity(plan.ops.len());
    let mut snapshots: Vec<(Box<str>, Option<String>)> = Vec::new();
    for op in &plan.ops {
        match op {
            PlannedOp::Edit {
                uri,
                version,
                edits_desc,
                position_encoding,
            } => {
                if let Some(policy) = policy {
                    policy.canonical_inside_uri_for_write(uri)?;
                }
                if let Some(expected) = version {
                    match ops.version_of(uri)? {
                        Some(cur) if cur == *expected => {}
                        Some(cur) => {
                            return Err(ScodeError::conflict(format!(
                                "version mismatch at execute for {uri}: plan expects {expected}, current is {cur}"
                            )));
                        }
                        None => {
                            return Err(ScodeError::conflict(format!(
                                "versioned edit for unknown document {uri} at execute"
                            )));
                        }
                    }
                }
                let text = ops.read_text(uri)?;
                snapshot_put(&mut snapshots, uri, Some(text.clone()));
                let coords = DocCoords::new(&text);
                let mut result = text;
                let mut desc = edits_desc.clone();
                desc.sort_by(|a, b| {
                    b.range
                        .start
                        .cmp(&a.range.start)
                        .then_with(|| b.range.end.cmp(&a.range.end))
                });
                for edit in &desc {
                    edit.range.validate()?;
                    let range =
                        encoded_range_to_line_col_range(edit.range, &coords, *position_encoding)?;
                    let start_byte = coords.line_col_to_byte(range.start)?;
                    let end_byte = coords.line_col_to_byte(range.end)?;
                    let (s, e) = (start_byte as usize, end_byte as usize);
                    if s > e
                        || e > result.len()
                        || !result.is_char_boundary(s)
                        || !result.is_char_boundary(e)
                    {
                        return Err(ScodeError::invalid_range(format!(
                            "edit range for {uri} out of bounds or splits a character"
                        )));
                    }
                    result.replace_range(s..e, &edit.new_text);
                }
                prepared.push(PreparedOp::Edit {
                    uri: uri.clone(),
                    result,
                });
            }
            PlannedOp::Create { uri } => {
                if let Some(policy) = policy {
                    policy.canonical_inside_uri_for_write(uri)?;
                }
                match ops.read_text(uri) {
                    Ok(_) => {
                        return Err(ScodeError::conflict(format!("file already exists: {uri}")));
                    }
                    // F2: only a genuine NotFound means "missing".
                    // Any other read error (invalid UTF-8 binary,
                    // permission, ...) propagates instead of being
                    // misread as an absent file.
                    Err(e) if e.code == ErrorCode::NotFound => {
                        snapshot_put(&mut snapshots, uri, None);
                    }
                    Err(e) => return Err(e),
                }
                prepared.push(PreparedOp::Create { uri: uri.clone() });
            }
            PlannedOp::Rename { old_uri, new_uri } => {
                if let Some(policy) = policy {
                    policy.canonical_inside_uri_for_write(old_uri)?;
                    policy.canonical_inside_uri_for_write(new_uri)?;
                }
                let text = ops.read_text(old_uri)?;
                snapshot_put(&mut snapshots, old_uri, Some(text));
                match ops.read_text(new_uri) {
                    Ok(_) => {
                        return Err(ScodeError::conflict(format!(
                            "rename target already exists: {new_uri}"
                        )));
                    }
                    // F2: only NotFound means the target is
                    // absent; other read errors (e.g. an existing
                    // binary target) propagate and the plan fails
                    // before anything is overwritten.
                    Err(e) if e.code == ErrorCode::NotFound => {
                        snapshot_put(&mut snapshots, new_uri, None);
                    }
                    Err(e) => return Err(e),
                }
                prepared.push(PreparedOp::Rename {
                    old_uri: old_uri.clone(),
                    new_uri: new_uri.clone(),
                });
            }
            PlannedOp::Delete { uri } => {
                if let Some(policy) = policy {
                    policy.canonical_inside_uri_for_write(uri)?;
                }
                let text = ops.read_text(uri)?;
                snapshot_put(&mut snapshots, uri, Some(text));
                prepared.push(PreparedOp::Delete { uri: uri.clone() });
            }
        }
    }
    // Phase 2: apply prepared ops; on any failure roll back the
    // already-applied prefix from snapshots (atomicity, H2).
    for (idx, prep) in prepared.iter().enumerate() {
        let applied = match prep {
            PreparedOp::Edit { uri, result } => ops.write_text(uri, result),
            PreparedOp::Create { uri } => ops.create_file(uri),
            PreparedOp::Rename { old_uri, new_uri } => ops.rename_file(old_uri, new_uri),
            PreparedOp::Delete { uri } => ops.delete_file(uri),
        };
        if let Err(e) = applied {
            rollback_plan(ops, &snapshots, &prepared[..idx]);
            return Err(e);
        }
    }
    Ok(())
}

/// Executes a validated plan through a FileOps, re-validating
/// edit versions against current state first and rolling back
/// every applied operation if a later one fails (H2). Text
/// edits are applied descending using byte ranges computed
/// from the original text (checked conversions; no panics).
/// Path policy is NOT re-checked here; use
/// execute_plan_with_policy for that (L3).
pub fn execute_plan(plan: &ApplyPlan, ops: &dyn FileOps) -> ScodeResult<()> {
    execute_plan_inner(plan, ops, None)
}

/// Like execute_plan, but additionally re-checks every path
/// against the write containment policy (roots only) at execute
/// time (closing the plan/execute TOCTOU for symlink swaps
/// between planning and execution, L3). Client::execute_plan
/// uses this variant.
pub fn execute_plan_with_policy(
    plan: &ApplyPlan,
    ops: &dyn FileOps,
    policy: &PathPolicy,
) -> ScodeResult<()> {
    execute_plan_inner(plan, ops, Some(policy))
}

/// Encoding of the converted ranges for one file: Utf16 once
/// they are editor coordinates; the server's own encoding when
/// no mirror existed and the raw columns are carried instead.
fn range_encoding(resolved: Option<&Arc<DocCoords>>, enc: PositionEncoding) -> PositionEncoding {
    if resolved.is_some() {
        PositionEncoding::Utf16
    } else {
        enc
    }
}

/// Converts an lsp-types WorkspaceEdit to IncomingEditOps.
/// Ranges of mirrored files convert through the resolver to
/// editor coordinates; ranges of unmirrored files are carried
/// raw and tagged with the server encoding, to be resolved
/// against the file's own contents at apply time.
pub fn convert_workspace_edit(
    edit: &lsp_types::WorkspaceEdit,
    resolver: &dyn Fn(&str) -> Option<Arc<DocCoords>>,
    enc: PositionEncoding,
) -> ScodeResult<Vec<IncomingEditOp>> {
    let mut out = Vec::new();
    if let Some(changes) = &edit.changes {
        for (uri, edits) in changes {
            let uri_str = uri.as_str().to_string();
            let coords = resolver(&uri_str);
            let mut converted = Vec::with_capacity(edits.len());
            for e in edits {
                let range = match &coords {
                    Some(c) => lsp_range_to_line_col_range(&e.range, c, enc)?,
                    None => LineColRange::new(
                        scode_proto::LineCol::new(e.range.start.line, e.range.start.character),
                        scode_proto::LineCol::new(e.range.end.line, e.range.end.character),
                    )?,
                };
                converted.push(IncomingTextEdit {
                    range,
                    new_text: e.new_text.clone().into_boxed_str(),
                });
            }
            out.push(IncomingEditOp::Text {
                uri: uri_str.into_boxed_str(),
                version: None,
                edits: converted,
                position_encoding: range_encoding(coords.as_ref(), enc),
            });
        }
    }
    if let Some(dcs) = &edit.document_changes {
        let push_tde = |tde: &lsp_types::TextDocumentEdit,
                        out: &mut Vec<IncomingEditOp>|
         -> ScodeResult<()> {
            let uri_str = tde.text_document.uri.as_str().to_string();
            let coords = resolver(&uri_str);
            let mut converted = Vec::with_capacity(tde.edits.len());
            for e in &tde.edits {
                let (raw_range, new_text) = match e {
                    lsp_types::OneOf::Left(te) => (&te.range, te.new_text.clone()),
                    lsp_types::OneOf::Right(ate) => {
                        (&ate.text_edit.range, ate.text_edit.new_text.clone())
                    }
                };
                let range = match &coords {
                    Some(c) => lsp_range_to_line_col_range(raw_range, c, enc)?,
                    None => LineColRange::new(
                        scode_proto::LineCol::new(raw_range.start.line, raw_range.start.character),
                        scode_proto::LineCol::new(raw_range.end.line, raw_range.end.character),
                    )?,
                };
                converted.push(IncomingTextEdit {
                    range,
                    new_text: new_text.into_boxed_str(),
                });
            }
            out.push(IncomingEditOp::Text {
                uri: uri_str.into_boxed_str(),
                version: tde.text_document.version,
                edits: converted,
                position_encoding: range_encoding(coords.as_ref(), enc),
            });
            Ok(())
        };
        match dcs {
            lsp_types::DocumentChanges::Edits(edits) => {
                for tde in edits {
                    push_tde(tde, &mut out)?;
                }
            }
            lsp_types::DocumentChanges::Operations(ops) => {
                for op in ops {
                    match op {
                        lsp_types::DocumentChangeOperation::Edit(tde) => push_tde(tde, &mut out)?,
                        lsp_types::DocumentChangeOperation::Op(resource) => match resource {
                            lsp_types::ResourceOp::Create(cf) => out.push(IncomingEditOp::Create {
                                uri: cf.uri.as_str().to_string().into_boxed_str(),
                            }),
                            lsp_types::ResourceOp::Rename(rf) => out.push(IncomingEditOp::Rename {
                                old_uri: rf.old_uri.as_str().to_string().into_boxed_str(),
                                new_uri: rf.new_uri.as_str().to_string().into_boxed_str(),
                            }),
                            lsp_types::ResourceOp::Delete(df) => out.push(IncomingEditOp::Delete {
                                uri: df.uri.as_str().to_string().into_boxed_str(),
                            }),
                        },
                    }
                }
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use scode_proto::LineCol;

    #[test]
    fn apply_response_guards() {
        let base = ResponseMeta {
            request_id: RequestId::new(1),
            responded_at: Revision::new(3),
            client_rev: Revision::new(3),
            cancelled: false,
            doc_closed: false,
            inflight: true,
        };
        assert!(apply_response(&base).is_ok());
        let mut stale = base.clone();
        stale.client_rev = Revision::new(4);
        assert_eq!(
            apply_response(&stale).unwrap_err().code,
            ErrorCode::Cancelled
        );
        let mut cancelled = base.clone();
        cancelled.cancelled = true;
        assert_eq!(
            apply_response(&cancelled).unwrap_err().code,
            ErrorCode::Cancelled
        );
        let mut closed = base;
        closed.doc_closed = true;
        assert_eq!(
            apply_response(&closed).unwrap_err().code,
            ErrorCode::Cancelled
        );
    }

    #[test]
    fn plan_version_mismatch_conflicts_and_descending_order() {
        let store = MemoryFileOps::new();
        let root = std::env::temp_dir();
        let policy = PathPolicy::new(vec![root.clone()], vec![]);
        let uri = path_to_file_uri(&root.join("w5-plan-test.rs"));
        std::fs::write(root.join("w5-plan-test.rs"), "hello world").unwrap();
        store.insert(&uri, 2, "hello world");
        let edit = |start: u32, end: u32, text: &str| IncomingTextEdit {
            range: LineColRange::new_unchecked_ordered(
                LineCol::new(0, start),
                LineCol::new(0, end),
            ),
            new_text: text.into(),
        };
        let ops = vec![IncomingEditOp::Text {
            uri: uri.clone().into_boxed_str(),
            version: Some(2),
            position_encoding: PositionEncoding::Utf16,
            edits: vec![edit(0, 5, "HELLO"), edit(6, 11, "WORLD")],
        }];
        let plan = plan_workspace_edit(&ops, &store, &policy).unwrap();
        execute_plan(&plan, &store).unwrap();
        assert_eq!(store.get(&uri).unwrap().1, "HELLO WORLD");
        // Stale version: conflict, nothing applied.
        let bad = vec![IncomingEditOp::Text {
            uri: uri.clone().into_boxed_str(),
            version: Some(1),
            position_encoding: PositionEncoding::Utf16,
            edits: vec![edit(0, 5, "xxxxx")],
        }];
        assert_eq!(
            plan_workspace_edit(&bad, &store, &policy).unwrap_err().code,
            ErrorCode::Conflict
        );
        assert_eq!(store.get(&uri).unwrap().1, "HELLO WORLD");
    }

    #[test]
    fn m1_convert_diagnostics_drops_oob_and_inverted_for_mirrored_doc() {
        let coords = DocCoords::new("abc\n");
        let params: lsp_types::PublishDiagnosticsParams = serde_json::from_value(serde_json::json!({
            "uri": "file:///x.rs",
            "diagnostics": [
                {"range": {"start": {"line": 999999, "character": 0}, "end": {"line": 999999, "character": 1}}, "severity": 1, "message": "oob"},
                {"range": {"start": {"line": 0, "character": 3}, "end": {"line": 0, "character": 1}}, "severity": 1, "message": "inverted"}
            ]
        })).unwrap();
        let out = convert_diagnostics(params, Some(&coords), PositionEncoding::Utf16);
        assert!(
            out.is_empty(),
            "oob/inverted diagnostics must be dropped for mirrored docs, got {out:?}"
        );
    }

    #[test]
    fn h2_execute_plan_revalidates_version_and_is_atomic() {
        let root = std::env::temp_dir();
        let policy = PathPolicy::new(vec![root.clone()], vec![]);
        let uri_a = path_to_file_uri(&root.join("w8-h2-a.rs"));
        let uri_b = path_to_file_uri(&root.join("w8-h2-b.rs"));
        let edit = |start: u32, end: u32, text: &str| IncomingTextEdit {
            range: LineColRange::new_unchecked_ordered(
                LineCol::new(0, start),
                LineCol::new(0, end),
            ),
            new_text: text.into(),
        };
        // Stale version at execute time must be rejected, text untouched.
        let store = MemoryFileOps::new();
        store.insert(&uri_a, 1, "hello world");
        let ops = vec![IncomingEditOp::Text {
            uri: uri_a.clone().into_boxed_str(),
            version: Some(1),
            position_encoding: PositionEncoding::Utf16,
            edits: vec![edit(0, 5, "HELLO")],
        }];
        let plan = plan_workspace_edit(&ops, &store, &policy).unwrap();
        store.insert(&uri_a, 2, "changed entirely");
        let r = execute_plan(&plan, &store);
        let after = store.get(&uri_a).unwrap().1;
        assert!(
            r.is_err(),
            "stale plan must be rejected at execute, got {r:?} text={after:?}"
        );
        assert_eq!(after, "changed entirely");
        // Atomicity: edit then create-existing must roll back the edit.
        let store2 = MemoryFileOps::new();
        store2.insert(&uri_a, 1, "hello");
        store2.insert(&uri_b, 0, "exists");
        let ops2 = vec![
            IncomingEditOp::Text {
                uri: uri_a.clone().into_boxed_str(),
                version: Some(1),
                position_encoding: PositionEncoding::Utf16,
                edits: vec![edit(0, 5, "HELLO")],
            },
            IncomingEditOp::Create {
                uri: uri_b.clone().into_boxed_str(),
            },
        ];
        let plan2 = plan_workspace_edit(&ops2, &store2, &policy).unwrap();
        let r2 = execute_plan(&plan2, &store2);
        assert!(r2.is_err(), "create-existing must fail the plan: {r2:?}");
        assert_eq!(
            store2.get(&uri_a).unwrap().1,
            "hello",
            "first edit must roll back on later failure"
        );
    }

    #[test]
    fn outside_root_rejected() {
        let root = std::env::temp_dir();
        let policy = PathPolicy::new(vec![root.clone()], vec![]);
        let store = MemoryFileOps::new();
        let ops = vec![IncomingEditOp::Create {
            uri: "file:///etc/w5-escape.rs".into(),
        }];
        assert_eq!(
            plan_workspace_edit(&ops, &store, &policy).unwrap_err().code,
            ErrorCode::Permission
        );
    }

    #[derive(Debug, Clone)]
    enum ApplyAction {
        Request(u32),
        Cancel(u32),
        Respond(u32),
        Apply(u32),
        BumpRev,
        Close,
        Open,
    }

    proptest! {
        /// LspSync mirror (stale_apply): AppliedWasAnswered,
        /// NoApplyAfterCancel, ClosedHasNoInflight.
        #[test]
        fn stale_apply(actions in proptest::collection::vec(
            prop_oneof![
                (0u32..3u32).prop_map(ApplyAction::Request),
                (0u32..3u32).prop_map(ApplyAction::Cancel),
                (0u32..3u32).prop_map(ApplyAction::Respond),
                (0u32..3u32).prop_map(ApplyAction::Apply),
                Just(ApplyAction::BumpRev),
                Just(ApplyAction::Close),
                Just(ApplyAction::Open),
            ], 0..28)) {
            let mut open = true;
            let mut rev = Revision::new(1);
            let mut inflight: std::collections::HashSet<u32> = Default::default();
            let mut cancelled: std::collections::HashSet<u32> = Default::default();
            let mut responded: HashMap<u32, Revision> = HashMap::new();
            let mut applied: std::collections::HashSet<u32> = Default::default();
            for action in actions {
                match action {
                    ApplyAction::Open => { open = true; }
                    ApplyAction::Close => {
                        open = false;
                        inflight.clear();
                        cancelled.clear();
                    }
                    ApplyAction::BumpRev => {
                        rev = Revision::new(rev.as_u64().saturating_add(1));
                    }
                    ApplyAction::Request(id) => {
                        if open && !inflight.contains(&id) && !applied.contains(&id) {
                            inflight.insert(id);
                        }
                    }
                    ApplyAction::Cancel(id) => {
                        if inflight.remove(&id) {
                            cancelled.insert(id);
                        }
                    }
                    ApplyAction::Respond(id) => {
                        if inflight.contains(&id) && !cancelled.contains(&id) {
                            responded.insert(id, rev);
                        }
                    }
                    ApplyAction::Apply(id) => {
                        let meta = ResponseMeta {
                            request_id: RequestId::new(u64::from(id) + 1),
                            responded_at: responded.get(&id).copied().unwrap_or(Revision::ZERO),
                            client_rev: rev,
                            cancelled: cancelled.contains(&id),
                            doc_closed: !open,
                            inflight: inflight.contains(&id),
                        };
                        let r = apply_response(&meta);
                        if r.is_ok() {
                            prop_assert!(meta.responded_at.as_u64() > 0);
                            prop_assert!(!cancelled.contains(&id));
                            prop_assert!(open);
                            prop_assert!(inflight.contains(&id));
                            inflight.remove(&id);
                            applied.insert(id);
                        } else {
                            // Err must be justified by the model.
                            prop_assert!(
                                cancelled.contains(&id)
                                    || !open
                                    || meta.responded_at != rev
                                    || !inflight.contains(&id)
                            );
                        }
                    }
                }
                prop_assert!(applied.is_disjoint(&cancelled));
                prop_assert!(!open || true);
                if !open {
                    prop_assert!(inflight.is_empty());
                }
                for a in &applied {
                    prop_assert!(responded.get(a).is_some_and(|v| v.as_u64() > 0));
                }
            }
        }
    }

    #[test]
    fn f9_duplicate_text_uri_and_overlap_rejected_at_plan_time() {
        let root = std::env::temp_dir();
        let policy = PathPolicy::new(vec![root.clone()], vec![]);
        let store = MemoryFileOps::new();
        let uri = path_to_file_uri(&root.join("w10-f9.rs"));
        store.insert(&uri, 1, "hello world");
        let edit = |start: u32, end: u32, text: &str| IncomingTextEdit {
            range: LineColRange::new_unchecked_ordered(
                LineCol::new(0, start),
                LineCol::new(0, end),
            ),
            new_text: text.into(),
        };
        // Two Text ops for the same uri: pre-fix the second
        // silently overwrote the first at execute time.
        let dup = vec![
            IncomingEditOp::Text {
                uri: uri.clone().into_boxed_str(),
                version: Some(1),
                position_encoding: PositionEncoding::Utf16,
                edits: vec![edit(0, 5, "HELLO")],
            },
            IncomingEditOp::Text {
                uri: uri.clone().into_boxed_str(),
                version: Some(1),
                position_encoding: PositionEncoding::Utf16,
                edits: vec![edit(6, 11, "WORLD")],
            },
        ];
        let r = plan_workspace_edit(&dup, &store, &policy);
        assert!(
            r.is_err() && r.as_ref().unwrap_err().code == ErrorCode::Conflict,
            "duplicate Text uris must be rejected at plan time: {r:?}"
        );
        // Overlapping ranges inside one Text op.
        let overlap = vec![IncomingEditOp::Text {
            uri: uri.clone().into_boxed_str(),
            version: Some(1),
            position_encoding: PositionEncoding::Utf16,
            edits: vec![edit(0, 5, "X"), edit(3, 8, "Y")],
        }];
        let r2 = plan_workspace_edit(&overlap, &store, &policy);
        assert!(
            r2.is_err(),
            "overlapping edits must be rejected at plan time: {r2:?}"
        );
        assert_eq!(store.get(&uri).unwrap().1, "hello world");
    }

    /// L1 (W11 LOW): a uri touched by more than one op kind in
    /// one plan must be rejected at plan time. Phase-1 snapshots
    /// are all pre-plan, so [Rename a->b, Edit a] used to execute
    /// Ok with both files changed (sequential semantics: Err).
    #[test]
    fn l1_cross_op_uri_reuse_rejected_at_plan_time() {
        let root = std::env::temp_dir();
        let policy = PathPolicy::new(vec![root.clone()], vec![]);
        let store = MemoryFileOps::new();
        let uri_a = path_to_file_uri(&root.join("w12-l1-a.rs"));
        let uri_b = path_to_file_uri(&root.join("w12-l1-b.rs"));
        let uri_c = path_to_file_uri(&root.join("w12-l1-c.rs"));
        store.insert(&uri_a, 1, "hello");
        let text_a = || IncomingEditOp::Text {
            uri: uri_a.clone().into_boxed_str(),
            version: Some(1),
            position_encoding: PositionEncoding::Utf16,
            edits: vec![IncomingTextEdit {
                range: LineColRange::new_unchecked_ordered(LineCol::new(0, 0), LineCol::new(0, 5)),
                new_text: "HELLO".into(),
            }],
        };
        let cases: Vec<(&str, Vec<IncomingEditOp>)> = vec![
            (
                "rename old side + text",
                vec![
                    IncomingEditOp::Rename {
                        old_uri: uri_a.clone().into_boxed_str(),
                        new_uri: uri_b.clone().into_boxed_str(),
                    },
                    text_a(),
                ],
            ),
            (
                "delete + text",
                vec![
                    IncomingEditOp::Delete {
                        uri: uri_a.clone().into_boxed_str(),
                    },
                    text_a(),
                ],
            ),
            (
                "rename new side + create",
                vec![
                    IncomingEditOp::Rename {
                        old_uri: uri_a.clone().into_boxed_str(),
                        new_uri: uri_b.clone().into_boxed_str(),
                    },
                    IncomingEditOp::Create {
                        uri: uri_b.clone().into_boxed_str(),
                    },
                ],
            ),
            (
                "text + rename into same uri",
                vec![
                    text_a(),
                    IncomingEditOp::Rename {
                        old_uri: uri_c.clone().into_boxed_str(),
                        new_uri: uri_a.clone().into_boxed_str(),
                    },
                ],
            ),
            (
                "create + create same uri",
                vec![
                    IncomingEditOp::Create {
                        uri: uri_b.clone().into_boxed_str(),
                    },
                    IncomingEditOp::Create {
                        uri: uri_b.clone().into_boxed_str(),
                    },
                ],
            ),
        ];
        for (name, ops) in cases {
            let r = plan_workspace_edit(&ops, &store, &policy);
            assert!(
                r.is_err() && r.as_ref().unwrap_err().code == ErrorCode::Conflict,
                "cross-op uri reuse ({name}) must be rejected at plan time: {r:?}"
            );
        }
        assert_eq!(store.get(&uri_a).unwrap().1, "hello");
    }

    /// L1 (W13 LOW): the cross-op claim must compare canonical
    /// paths, not raw URI strings. Execution canonicalizes each
    /// URI (percent-decoding, localhost, dot segments, double
    /// slashes), so variant spellings of an already-claimed file
    /// used to plan and execute Ok where sequential semantics
    /// is Err with the store unchanged.
    #[test]
    fn w14_l1_variant_uri_spellings_rejected_at_plan_time() {
        let root = std::env::temp_dir();
        let policy = PathPolicy::new(vec![root.clone()], vec![]);
        let store = MemoryFileOps::new();
        let uri_a = path_to_file_uri(&root.join("w14-l1-a.rs"));
        let uri_b = path_to_file_uri(&root.join("w14-l1-b.rs"));
        store.insert(&uri_a, 1, "hello");
        let root_str = root.to_string_lossy().trim_end_matches('/').to_string();
        let variants: Vec<(&str, String)> = vec![
            ("percent-%61", uri_a.replace("w14-l1-a", "w14-l1-%61")),
            ("dot-segment", format!("file://{root_str}/./w14-l1-a.rs")),
            (
                "localhost",
                format!("file://localhost{root_str}/w14-l1-a.rs"),
            ),
            ("double-slash", format!("file://{root_str}//w14-l1-a.rs")),
        ];
        // version: None so the version check cannot mask the
        // claim bug (variant keys are absent from the store).
        let edit_on = |uri: &str| IncomingEditOp::Text {
            uri: uri.to_string().into_boxed_str(),
            version: None,
            position_encoding: PositionEncoding::Utf16,
            edits: vec![IncomingTextEdit {
                range: LineColRange::new_unchecked_ordered(LineCol::new(0, 0), LineCol::new(0, 5)),
                new_text: "HELLO".into(),
            }],
        };
        for (name, variant) in &variants {
            assert_ne!(variant, &uri_a, "variant spelling must differ ({name})");
            let rename_then_edit = vec![
                IncomingEditOp::Rename {
                    old_uri: uri_a.clone().into_boxed_str(),
                    new_uri: uri_b.clone().into_boxed_str(),
                },
                edit_on(variant),
            ];
            let r = plan_workspace_edit(&rename_then_edit, &store, &policy);
            assert!(
                r.is_err() && r.as_ref().unwrap_err().code == ErrorCode::Conflict,
                "variant uri ({name}: {variant}) after rename must be rejected at plan time: {r:?}"
            );
            let delete_then_edit = vec![
                IncomingEditOp::Delete {
                    uri: uri_a.clone().into_boxed_str(),
                },
                edit_on(variant),
            ];
            let r2 = plan_workspace_edit(&delete_then_edit, &store, &policy);
            assert!(
                r2.is_err() && r2.as_ref().unwrap_err().code == ErrorCode::Conflict,
                "variant uri ({name}: {variant}) after delete must be rejected at plan time: {r2:?}"
            );
        }
        // Self-rename through a variant spelling is also a
        // double claim on one canonical path.
        let self_rename = vec![IncomingEditOp::Rename {
            old_uri: uri_a.clone().into_boxed_str(),
            new_uri: variants[0].1.clone().into_boxed_str(),
        }];
        let r3 = plan_workspace_edit(&self_rename, &store, &policy);
        assert!(
            r3.is_err() && r3.as_ref().unwrap_err().code == ErrorCode::Conflict,
            "self-rename via variant spelling must be rejected at plan time: {r3:?}"
        );
        assert_eq!(store.get(&uri_a).unwrap().1, "hello");
    }

    #[test]
    fn f2_memory_rename_refuses_existing_target() {
        let store = MemoryFileOps::new();
        store.insert("file:///a.rs", 1, "aaa");
        store.insert("file:///b.rs", 1, "bbb");
        let r = store.rename_file("file:///a.rs", "file:///b.rs");
        assert!(
            r.is_err(),
            "rename onto an existing target must fail, got {r:?}"
        );
        assert_eq!(store.get("file:///a.rs").unwrap().1, "aaa");
        assert_eq!(store.get("file:///b.rs").unwrap().1, "bbb");
    }

    /// FileOps stub whose read_text reports NotFound for an
    /// existing binary target (any read error used to be treated
    /// as "missing" -> snapshot None -> rollback deleted it).
    struct StubOps {
        files: Mutex<HashMap<Box<str>, String>>,
        unreadable: Vec<Box<str>>,
    }

    impl FileOps for StubOps {
        fn version_of(&self, uri: &str) -> ScodeResult<Option<i32>> {
            Ok(self.files.lock().get(uri).map(|_| 1))
        }
        fn read_text(&self, uri: &str) -> ScodeResult<String> {
            if self.unreadable.iter().any(|u| u.as_ref() == uri) {
                return Err(ScodeError::new(
                    ErrorCode::NotFound,
                    "unreadable (binary) target",
                ));
            }
            match self.files.lock().get(uri) {
                Some(t) => Ok(t.clone()),
                None => Err(ScodeError::new(ErrorCode::NotFound, "missing")),
            }
        }
        fn write_text(&self, uri: &str, text: &str) -> ScodeResult<()> {
            self.files.lock().insert(uri.into(), text.to_string());
            Ok(())
        }
        fn create_file(&self, uri: &str) -> ScodeResult<()> {
            let mut guard = self.files.lock();
            if guard.contains_key(uri) {
                return Err(ScodeError::conflict("file already exists"));
            }
            guard.insert(uri.into(), String::new());
            Ok(())
        }
        fn rename_file(&self, old_uri: &str, new_uri: &str) -> ScodeResult<()> {
            let mut guard = self.files.lock();
            if guard.contains_key(new_uri) {
                return Err(ScodeError::conflict("rename target exists"));
            }
            match guard.remove(old_uri) {
                Some(v) => {
                    guard.insert(new_uri.into(), v);
                    Ok(())
                }
                None => Err(ScodeError::new(
                    ErrorCode::NotFound,
                    "rename source missing",
                )),
            }
        }
        fn delete_file(&self, uri: &str) -> ScodeResult<()> {
            match self.files.lock().remove(uri) {
                Some(_) => Ok(()),
                None => Err(ScodeError::new(
                    ErrorCode::NotFound,
                    "delete target missing",
                )),
            }
        }
    }

    #[test]
    fn f2_rollback_never_deletes_unapplied_create_target() {
        let root = std::env::temp_dir();
        let policy = PathPolicy::new(vec![root.clone()], vec![]);
        let bin_uri = path_to_file_uri(&root.join("w10-f2-target.bin"));
        let mut files: HashMap<Box<str>, String> = HashMap::new();
        files.insert(bin_uri.clone().into_boxed_str(), "raw-bytes".to_string());
        let stub = StubOps {
            files: Mutex::new(files),
            unreadable: vec![bin_uri.clone().into_boxed_str()],
        };
        let ops = vec![IncomingEditOp::Create {
            uri: bin_uri.clone().into_boxed_str(),
        }];
        let plan = plan_workspace_edit(&ops, &stub, &policy).unwrap();
        let r = execute_plan(&plan, &stub);
        assert!(r.is_err(), "create on existing target must fail: {r:?}");
        assert_eq!(
            stub.files.lock().get(bin_uri.as_str()).map(|s| s.as_str()),
            Some("raw-bytes"),
            "rollback must restore only applied ops; the pre-existing target must survive"
        );
    }

    #[test]
    fn f7_unmirrored_diagnostics_and_hover_ranges_dropped() {
        let m = u32::MAX;
        let params: lsp_types::PublishDiagnosticsParams = serde_json::from_value(serde_json::json!({
            "uri": "file:///x.rs",
            "diagnostics": [
                {"range": {"start": {"line": m, "character": m}, "end": {"line": m, "character": m}}, "severity": 1, "message": "garbage"}
            ]
        })).unwrap();
        let out = convert_diagnostics(params, None, PositionEncoding::Utf16);
        assert!(
            out.is_empty(),
            "unmirrored u32::MAX diagnostics must be dropped, kept {out:?}"
        );
        let hover = lsp_types::Hover {
            contents: lsp_types::HoverContents::Markup(lsp_types::MarkupContent {
                kind: lsp_types::MarkupKind::Markdown,
                value: "hi".to_string(),
            }),
            range: Some(lsp_types::Range {
                start: lsp_types::Position {
                    line: u32::MAX,
                    character: u32::MAX,
                },
                end: lsp_types::Position {
                    line: u32::MAX,
                    character: u32::MAX,
                },
            }),
        };
        let out_hover = convert_hover(&hover, None, PositionEncoding::Utf16);
        assert_eq!(out_hover.text.as_ref(), "hi");
        assert!(
            out_hover.range.is_none(),
            "unmirrored garbage hover range must be dropped, kept {:?}",
            out_hover.range
        );
    }

    #[test]
    fn w32_g18_convert_completion_decodes_both_optional_fields() {
        let coords = DocCoords::new("héllo\n");
        let item = lsp_types::CompletionItem {
            label: "héllo".to_string(),
            additional_text_edits: Some(vec![lsp_types::TextEdit {
                range: lsp_types::Range {
                    start: lsp_types::Position {
                        line: 0,
                        character: 0,
                    },
                    end: lsp_types::Position {
                        line: 0,
                        character: 2,
                    },
                },
                new_text: "imported".to_string(),
            }]),
            ..Default::default()
        };
        let list = convert_completion(
            lsp_types::CompletionResponse::List(lsp_types::CompletionList {
                is_incomplete: true,
                items: vec![item],
            }),
            Some(&coords),
            PositionEncoding::Utf16,
        );
        assert!(list.is_incomplete, "{list:?}");
        assert_eq!(list.items.len(), 1, "{list:?}");
        assert_eq!(list.items[0].label.as_ref(), "héllo");
        assert_eq!(
            list.items[0].additional_text_edits.len(),
            1,
            "{:?}",
            list.items[0]
        );
        let edit = &list.items[0].additional_text_edits[0];
        assert_eq!((edit.start_utf16, edit.end_utf16), (0, 2), "{edit:?}");
        assert_eq!(edit.new_text.as_ref(), "imported");

        let array = convert_completion(
            lsp_types::CompletionResponse::Array(vec![lsp_types::CompletionItem {
                label: "plain".to_string(),
                ..Default::default()
            }]),
            Some(&coords),
            PositionEncoding::Utf16,
        );
        assert!(!array.is_incomplete, "{array:?}");
        assert!(
            array.items[0].additional_text_edits.is_empty(),
            "{:?}",
            array.items[0]
        );

        let unmirrored = convert_completion(
            lsp_types::CompletionResponse::List(lsp_types::CompletionList {
                is_incomplete: true,
                items: vec![lsp_types::CompletionItem {
                    label: "x".to_string(),
                    additional_text_edits: Some(vec![lsp_types::TextEdit {
                        range: lsp_types::Range {
                            start: lsp_types::Position {
                                line: 0,
                                character: 0,
                            },
                            end: lsp_types::Position {
                                line: 0,
                                character: 1,
                            },
                        },
                        new_text: "y".to_string(),
                    }]),
                    ..Default::default()
                }],
            }),
            None,
            PositionEncoding::Utf16,
        );
        assert!(unmirrored.is_incomplete, "{unmirrored:?}");
        assert!(
            unmirrored.items[0].additional_text_edits.is_empty(),
            "no mirror, no fabricated edit: {:?}",
            unmirrored.items[0]
        );
    }
}

#[cfg(test)]
mod h16_tests {
    use super::*;
    use crate::positions::PositionEncoding;
    use lsp_types::{Position, Range, TextEdit, Url, WorkspaceEdit};
    use std::collections::HashMap;

    fn utf8_rename_edit(uri: &str) -> WorkspaceEdit {
        WorkspaceEdit {
            changes: Some(HashMap::from([(
                Url::parse(uri).expect("uri"),
                vec![TextEdit {
                    range: Range::new(Position::new(0, 7), Position::new(0, 8)),
                    new_text: "y".into(),
                }],
            )])),
            document_changes: None,
            change_annotations: None,
        }
    }

    #[test]
    fn utf8_server_edit_on_closed_non_ascii_file_replaces_exact_bytes() {
        let dir = std::env::temp_dir().join(format!("h16-lsp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("closed.rs");
        std::fs::write(&path, "let —x = 1;\n").expect("fixture");
        let uri = path_to_file_uri(&path);
        let ops =
            convert_workspace_edit(&utf8_rename_edit(&uri), &|_| None, PositionEncoding::Utf8)
                .expect("convert");
        let store = MemoryFileOps::new();
        store.insert(&uri, 1, "let —x = 1;\n");
        let policy = PathPolicy::new(vec![dir.clone()], vec![]);
        let plan = plan_workspace_edit(&ops, &store, &policy).expect("plan");
        execute_plan(&plan, &store).expect("execute");
        assert_eq!(
            store.get(&uri).map(|(_, t)| t),
            Some("let —y = 1;\n".to_string()),
            "H16: UTF-8 byte column must be resolved against the closed file's own coords"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod m50_tests {
    use super::*;
    use crate::positions::PositionEncoding;
    use scode_proto::LineCol;

    fn fixture(tag: &str) -> (PathBuf, PathBuf, MemoryFileOps, PathPolicy) {
        let base = std::env::temp_dir().join(format!("m50-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let ws = base.join("ws");
        let dep = base.join("dep");
        std::fs::create_dir_all(&ws).expect("ws");
        std::fs::create_dir_all(&dep).expect("dep");
        std::fs::write(dep.join("lib.rs"), "fn lib() {}\n").expect("dep file");
        let ws_c = std::fs::canonicalize(&ws).expect("ws canon");
        let dep_c = std::fs::canonicalize(&dep).expect("dep canon");
        (
            ws_c.clone(),
            dep_c.clone(),
            MemoryFileOps::new(),
            PathPolicy::new(vec![ws_c], vec![dep_c]),
        )
    }

    fn text_op(uri: &str) -> IncomingEditOp {
        IncomingEditOp::Text {
            uri: uri.into(),
            version: None,
            position_encoding: PositionEncoding::Utf16,
            edits: vec![IncomingTextEdit {
                range: LineColRange::new_unchecked_ordered(LineCol::new(0, 0), LineCol::new(0, 3)),
                new_text: "pub".into(),
            }],
        }
    }

    #[test]
    fn allowed_roots_are_readable_but_not_writable() {
        let (ws, dep, store, policy) = fixture("edit");
        assert!(policy.canonical_inside(&dep).is_ok(), "reads stay allowed");
        let dep_file = dep.join("lib.rs");
        let uri = path_to_file_uri(&dep_file);
        store.insert(&uri, 1, "fn lib() {}\n");
        let ops = [
            text_op(&uri),
            IncomingEditOp::Create {
                uri: path_to_file_uri(&dep.join("new.rs")).into(),
            },
            IncomingEditOp::Rename {
                old_uri: uri.clone().into(),
                new_uri: path_to_file_uri(&dep.join("renamed.rs")).into(),
            },
            IncomingEditOp::Delete {
                uri: uri.clone().into(),
            },
        ];
        for op in &ops {
            let err = plan_workspace_edit(std::slice::from_ref(op), &store, &policy)
                .expect_err("write into an allowed (read-only) root must be refused");
            assert_eq!(err.code, ErrorCode::Permission, "{op:?}: {err}");
        }
        let err = execute_plan_with_policy(
            &ApplyPlan::validated(
                &[text_op(&uri)],
                &store,
                &PathPolicy::new(vec![dep], vec![]),
            )
            .expect("plan under a writable policy"),
            &store,
            &policy,
        )
        .expect_err("execute must re-check write containment");
        assert_eq!(err.code, ErrorCode::Permission, "{err}");
        assert_eq!(
            store.get(&uri).map(|(_, t)| t),
            Some("fn lib() {}\n".into())
        );
        let _ = ws;
    }
}
