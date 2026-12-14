#![forbid(unsafe_code)]

//! Per-document LSP synchronization (060 section 5; TLA LspSync
//! DidChange). Source of truth is the Editor/scode-doc delta; this
//! module converts TextEdits (utf-16 offsets) to ranged content
//! changes in the negotiated server encoding, debounces merges
//! (75 ms), caps a notification at 200 changes before falling back
//! to full text, honours Full sync kind (at most every 150 ms),
//! and gates files over 20 MB (opt-in full only, never over
//! 100 MB). Invariants: version strictly increases; never a change
//! for a closed document; server version never ahead of client.

use crate::positions::{PositionEncoding, line_col_to_lsp};
use lsp_types::Range as LspRange;
use parking_lot::Mutex;
use scode_doc::{DocCoords, apply_edits_to_string};
use scode_proto::{DocDelta, DocId, ErrorCode, Revision, ScodeError, ScodeResult};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Files at or below this size sync normally (20 MB).
pub const LARGE_FILE_BYTES: usize = 20 * 1024 * 1024;
/// Files above this size never sync (100 MB).
pub const MAX_FILE_BYTES: usize = 100 * 1024 * 1024;
/// Changes per notification before falling back to full text.
pub const MAX_CHANGES_PER_NOTIFICATION: usize = 200;

/// Whether LSP sync is enabled for a file of byte_len, given the
/// large-file opt-in. Over 100 MB: never. Over 20 MB: only when
/// opted in (full sync only; enforced by effective_kind).
#[must_use]
pub fn sync_enabled_for_size(byte_len: usize, large_file_opt_in: bool) -> bool {
    if byte_len > MAX_FILE_BYTES {
        false
    } else if byte_len > LARGE_FILE_BYTES {
        large_file_opt_in
    } else {
        true
    }
}

/// Server-declared document sync kind (subset we act on).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum SyncKind {
    /// No sync declared yet; treat as incremental (client default).
    #[default]
    Incremental,
    /// Always send full text.
    Full,
    /// Server declared no sync.
    None,
}

impl SyncKind {
    /// Maps the LSP numeric sync kind (0 none, 1 full, 2 incremental).
    #[must_use]
    pub fn from_lsp_value(v: i32) -> Self {
        match v {
            1 => Self::Full,
            0 => Self::None,
            _ => Self::Incremental,
        }
    }
}

/// Tunables for DocumentSync; defaults are the 060 section 5 values.
#[derive(Clone, Debug)]
pub struct SyncConfig {
    /// Debounce window merging edits into one didChange.
    pub debounce: Duration,
    /// Minimum interval between full-text sends in Full mode.
    pub full_interval: Duration,
    /// Changes per notification before full-text fallback.
    pub max_changes: usize,
    /// Opt in to syncing files over 20 MB (full only, under 100 MB).
    pub large_file_opt_in: bool,
}

impl Default for SyncConfig {
    fn default() -> Self {
        Self {
            debounce: Duration::from_millis(75),
            full_interval: Duration::from_millis(150),
            max_changes: MAX_CHANGES_PER_NOTIFICATION,
            large_file_opt_in: false,
        }
    }
}

/// Parameters for textDocument/didOpen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DidOpenOut {
    /// Document URI.
    pub uri: Box<str>,
    /// Language identifier.
    pub language_id: Box<str>,
    /// LSP version (1 at open; preserved value on restart reopen).
    pub version: i32,
    /// Full document text.
    pub text: Box<str>,
    /// False when the large-file gate disabled sync for this doc.
    pub enabled: bool,
}

/// One content change in server encoding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContentChangeOut {
    /// Range in server encoding; None means full text.
    pub range: Option<LspRange>,
    /// Replacement text.
    pub text: Box<str>,
}

/// Parameters for textDocument/didChange.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DidChangeOut {
    /// Document URI.
    pub uri: Box<str>,
    /// Strictly increasing LSP version.
    pub version: i32,
    /// Changes, applied in order.
    pub changes: Vec<ContentChangeOut>,
}

/// Parameters for textDocument/didClose.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DidCloseOut {
    /// Document URI.
    pub uri: Box<str>,
}

/// Parameters for textDocument/didSave.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DidSaveOut {
    /// Document URI.
    pub uri: Box<str>,
    /// Full text when the server requested it.
    pub text: Option<Box<str>>,
}

struct DocState {
    uri: Box<str>,
    language_id: Box<str>,
    text: String,
    coords: Arc<DocCoords>,
    client_rev: Revision,
    server_version: i32,
    pending: Vec<ContentChangeOut>,
    pending_version: i32,
    pending_since: Option<Instant>,
    last_full_sent: Option<Instant>,
    encoding: PositionEncoding,
    kind: SyncKind,
    enabled: bool,
    will_save_registered: bool,
    did_save_registered: bool,
    did_save_include_text: bool,
}

/// Mirror of open documents and their outbound sync state.
pub struct DocumentSync {
    config: SyncConfig,
    docs: Mutex<HashMap<DocId, DocState>>,
}

impl Default for DocumentSync {
    fn default() -> Self {
        Self::new(SyncConfig::default())
    }
}

impl DocumentSync {
    /// Creates an empty sync manager.
    #[must_use]
    pub fn new(config: SyncConfig) -> Self {
        Self {
            config,
            docs: Mutex::new(HashMap::new()),
        }
    }

    /// Records the negotiated encoding/kind for a document. Called
    /// when its server finishes initialize (and on restart).
    pub fn set_server_params(&self, doc: DocId, enc: PositionEncoding, kind: SyncKind) {
        if let Some(st) = self.docs.lock().get_mut(&doc) {
            st.encoding = enc;
            st.kind = kind;
            st.pending.clear();
            st.pending_since = None;
        }
    }

    /// Sets server params for every open document.
    pub fn set_server_params_all(&self, enc: PositionEncoding, kind: SyncKind) {
        let mut guard = self.docs.lock();
        for st in guard.values_mut() {
            st.encoding = enc;
            st.kind = kind;
            st.pending.clear();
            st.pending_since = None;
        }
    }

    /// Opens a document at LSP version 1 (client revision zero).
    /// Re-opening a live DocId is E_CONFLICT.
    pub fn did_open(
        &self,
        doc: DocId,
        uri: &str,
        language_id: &str,
        text: &str,
    ) -> ScodeResult<DidOpenOut> {
        let enabled = sync_enabled_for_size(text.len(), self.config.large_file_opt_in);
        let state = DocState {
            uri: uri.into(),
            language_id: language_id.into(),
            coords: Arc::new(DocCoords::new(text)),
            text: text.to_string(),
            client_rev: Revision::ZERO,
            server_version: 1,
            pending: Vec::new(),
            pending_version: 1,
            pending_since: None,
            last_full_sent: None,
            encoding: PositionEncoding::Utf16,
            kind: SyncKind::Incremental,
            enabled,
            will_save_registered: false,
            did_save_registered: false,
            did_save_include_text: false,
        };
        let mut guard = self.docs.lock();
        if guard.contains_key(&doc) {
            return Err(ScodeError::conflict(format!(
                "document {doc} is already open"
            )));
        }
        guard.insert(doc, state);
        Ok(DidOpenOut {
            uri: uri.into(),
            language_id: language_id.into(),
            version: 1,
            text: text.into(),
            enabled,
        })
    }

    /// Reopen parameters after a server restart: preserved version
    /// (client revision is untouched by restarts).
    pub fn reopen_params(&self, doc: DocId) -> Option<DidOpenOut> {
        let guard = self.docs.lock();
        guard.get(&doc).map(|st| DidOpenOut {
            uri: st.uri.clone(),
            language_id: st.language_id.clone(),
            version: st.server_version,
            text: st.text.clone().into(),
            enabled: st.enabled,
        })
    }

    /// Applies a delta locally and queues content changes. Sending
    /// is deferred to flush_due (debounce); force paths (save,
    /// tests) call flush_due with force=true. A delta whose from
    /// does not match the mirrored revision is E_CONFLICT and
    /// changes nothing. Closed/unknown docs are E_NOT_FOUND.
    pub fn did_change(&self, delta: &DocDelta) -> ScodeResult<()> {
        delta.validate_monotonic()?;
        delta.validate_edits()?;
        let mut guard = self.docs.lock();
        let Some(st) = guard.get_mut(&delta.doc) else {
            return Err(ScodeError::new(
                ErrorCode::NotFound,
                format!("did_change for unopened document {}", delta.doc),
            ));
        };
        if !st.enabled {
            // Large-file gated: mirror tracks revision only.
            if delta.from != st.client_rev {
                return Err(ScodeError::conflict("revision gap on gated document"));
            }
            let new_text = apply_edits_to_string(&st.text, delta.edits_slice())?;
            let new_coords = Arc::new(DocCoords::new(&new_text));
            if new_coords.len_utf16() != delta.full_len_utf16 {
                return Err(ScodeError::conflict(format!(
                    "delta full_len_utf16 {} != mirrored length {}",
                    delta.full_len_utf16,
                    new_coords.len_utf16()
                )));
            }
            st.text = new_text;
            st.coords = new_coords;
            st.client_rev = delta.to;
            return Ok(());
        }
        if delta.from != st.client_rev {
            return Err(ScodeError::conflict(format!(
                "revision gap for {}: mirror at {}, delta from {}",
                delta.doc, st.client_rev, delta.from
            )));
        }
        // Convert edits against the pre-edit coords/encoding.
        // C1: queue each delta's edits in DESCENDING order. LSP
        // servers apply contentChanges sequentially against the
        // evolving text, so pre-edit coordinates only line up if
        // later edits land first. (Multiple deltas stay in delta
        // order: each delta is descending w.r.t. the text the
        // server holds when that delta starts applying.)
        let old_coords = Arc::clone(&st.coords);
        let mut converted: Vec<ContentChangeOut> = Vec::with_capacity(delta.edits.len());
        if st.kind == SyncKind::Incremental {
            for edit in delta.edits_slice().iter().rev() {
                let start_lc = old_coords.utf16_to_line_col(edit.start_utf16)?;
                let end_lc = old_coords.utf16_to_line_col(edit.end_utf16)?;
                let range = LspRange {
                    start: line_col_to_lsp(start_lc, &old_coords, st.encoding)?,
                    end: line_col_to_lsp(end_lc, &old_coords, st.encoding)?,
                };
                converted.push(ContentChangeOut {
                    range: Some(range),
                    text: Box::from(edit.new_text.as_ref()),
                });
            }
        }
        let new_text = apply_edits_to_string(&st.text, delta.edits_slice())?;
        let new_coords = Arc::new(DocCoords::new(&new_text));
        if new_coords.len_utf16() != delta.full_len_utf16 {
            return Err(ScodeError::conflict(format!(
                "delta full_len_utf16 {} != mirrored length {}",
                delta.full_len_utf16,
                new_coords.len_utf16()
            )));
        }
        let lsp_version = lsp_version_of(delta.to)?;
        // L8: debounce counts from the LAST edit (060 section 5),
        // so every change restarts the window.
        st.pending_since = Some(Instant::now());
        match st.kind {
            SyncKind::Incremental => {
                st.pending.extend(converted);
            }
            SyncKind::Full => {
                // Ranges discarded; flush sends full text.
                if st.pending.is_empty() {
                    st.pending.push(ContentChangeOut {
                        range: None,
                        text: Box::<str>::from(""),
                    });
                }
            }
            SyncKind::None => {}
        }
        st.pending_version = lsp_version;
        st.text = new_text;
        st.coords = new_coords;
        st.client_rev = delta.to;
        Ok(())
    }

    /// Peeks due didChange notifications WITHOUT advancing any
    /// state (H1 peek/commit split): pending changes and
    /// server_version are unchanged until commit_flush is called
    /// for the subset actually enqueued to a server. Incremental
    /// batches wait for the debounce window (from the last edit)
    /// unless force; Full sends wait for the full interval unless
    /// force. More than max_changes pending changes collapse to
    /// one full-text change.
    pub fn flush_due(&self, now: Instant, force: bool) -> ScodeResult<Vec<DidChangeOut>> {
        let mut out = Vec::new();
        let guard = self.docs.lock();
        for st in guard.values() {
            if !st.enabled || st.pending.is_empty() || st.kind == SyncKind::None {
                continue;
            }
            let due = if force {
                true
            } else {
                match st.pending_since {
                    Some(since) => now.duration_since(since) >= self.config.debounce,
                    None => true,
                }
            };
            if !due {
                continue;
            }
            if st.pending_version <= st.server_version {
                continue;
            }
            if st.kind == SyncKind::Full {
                if !force
                    && let Some(last) = st.last_full_sent
                    && now.duration_since(last) < self.config.full_interval
                {
                    continue;
                }
                out.push(DidChangeOut {
                    uri: st.uri.clone(),
                    version: st.pending_version,
                    changes: vec![ContentChangeOut {
                        range: None,
                        text: st.text.clone().into(),
                    }],
                });
                continue;
            }
            // Incremental.
            let changes = if st.pending.len() > self.config.max_changes {
                vec![ContentChangeOut {
                    range: None,
                    text: st.text.clone().into(),
                }]
            } else {
                st.pending.clone()
            };
            out.push(DidChangeOut {
                uri: st.uri.clone(),
                version: st.pending_version,
                changes,
            });
        }
        Ok(out)
    }

    /// Commits a peeked flush for exactly the notifications the
    /// caller successfully enqueued: server_version advances to
    /// the peeked version and pending changes for that version
    /// are dropped. Notifications not committed stay pending and
    /// will be peeked again by the next flush_due.
    pub fn commit_flush(&self, flushed: &[DidChangeOut], now: Instant) {
        let mut guard = self.docs.lock();
        for change in flushed {
            for st in guard.values_mut() {
                if st.uri.as_ref() == change.uri.as_ref()
                    && st.pending_version == change.version
                    && st.server_version < change.version
                {
                    st.server_version = change.version;
                    if st.kind == SyncKind::Full {
                        st.last_full_sent = Some(now);
                    }
                    st.pending.clear();
                    st.pending_since = None;
                }
            }
        }
    }

    /// Whether any document has queued (uncommitted) changes.
    /// Used by the client debounce timer to know when to stop.
    #[must_use]
    pub fn any_pending(&self) -> bool {
        self.docs
            .lock()
            .values()
            .any(|st| st.enabled && !st.pending.is_empty() && st.kind != SyncKind::None)
    }

    /// Closes a document, dropping its pending changes. Returns
    /// the didClose parameters; unknown docs are E_NOT_FOUND.
    pub fn did_close(&self, doc: DocId) -> ScodeResult<DidCloseOut> {
        match self.docs.lock().remove(&doc) {
            Some(st) => Ok(DidCloseOut { uri: st.uri }),
            None => Err(ScodeError::new(
                ErrorCode::NotFound,
                format!("did_close for unopened document {doc}"),
            )),
        }
    }

    /// Registers willSave/didSave capability for a document.
    pub fn register_save(
        &self,
        doc: DocId,
        will_save: bool,
        did_save: bool,
        did_save_include_text: bool,
    ) {
        if let Some(st) = self.docs.lock().get_mut(&doc) {
            st.will_save_registered = will_save;
            st.did_save_registered = did_save;
            st.did_save_include_text = did_save_include_text;
        }
    }

    /// willSave parameters when registered, else None.
    pub fn will_save(&self, doc: DocId) -> Option<Box<str>> {
        let guard = self.docs.lock();
        guard.get(&doc).and_then(|st| {
            if st.will_save_registered {
                Some(st.uri.clone())
            } else {
                None
            }
        })
    }

    /// didSave parameters when registered, else None; includes
    /// full text only when the server asked for it.
    pub fn did_save(&self, doc: DocId) -> Option<DidSaveOut> {
        let guard = self.docs.lock();
        guard.get(&doc).and_then(|st| {
            if st.did_save_registered {
                Some(DidSaveOut {
                    uri: st.uri.clone(),
                    text: if st.did_save_include_text {
                        Some(st.text.clone().into())
                    } else {
                        None
                    },
                })
            } else {
                None
            }
        })
    }

    /// Whether the document is currently open.
    #[must_use]
    pub fn is_open(&self, doc: DocId) -> bool {
        self.docs.lock().contains_key(&doc)
    }

    /// Current client (mirror) revision, if open.
    #[must_use]
    pub fn client_revision(&self, doc: DocId) -> Option<Revision> {
        self.docs.lock().get(&doc).map(|st| st.client_rev)
    }

    /// Last LSP version sent to the server (ServerNotAhead side).
    #[must_use]
    pub fn server_version(&self, doc: DocId) -> Option<i32> {
        self.docs.lock().get(&doc).map(|st| st.server_version)
    }

    /// Snapshot of the mirrored text.
    #[must_use]
    pub fn text_snapshot(&self, doc: DocId) -> Option<String> {
        self.docs.lock().get(&doc).map(|st| st.text.clone())
    }

    /// Cached coordinates for the mirrored text (shared; rebuilds
    /// happen only on change).
    #[must_use]
    pub fn coords(&self, doc: DocId) -> Option<Arc<DocCoords>> {
        self.docs.lock().get(&doc).map(|st| Arc::clone(&st.coords))
    }

    /// URI of an open document.
    #[must_use]
    pub fn uri_of(&self, doc: DocId) -> Option<String> {
        self.docs.lock().get(&doc).map(|st| (*st.uri).to_string())
    }

    /// All open document ids (sorted for determinism).
    #[must_use]
    pub fn open_docs(&self) -> Vec<DocId> {
        let mut ids: Vec<DocId> = self.docs.lock().keys().copied().collect();
        ids.sort();
        ids
    }

    /// Number of queued (unflushed) changes for a document.
    #[must_use]
    pub fn pending_count(&self, doc: DocId) -> usize {
        self.docs.lock().get(&doc).map_or(0, |st| st.pending.len())
    }

    /// Effective sync kind with the large-file rule applied:
    /// opted-in large files sync Full only.
    #[must_use]
    pub fn effective_kind(&self, doc: DocId) -> Option<SyncKind> {
        self.docs.lock().get(&doc).map(|st| {
            if st.enabled && st.text.len() > LARGE_FILE_BYTES {
                SyncKind::Full
            } else {
                st.kind
            }
        })
    }
}

/// LSP version for a client revision: revision 0 opens at version
/// 1, so version = revision + 1, checked into i32 range.
pub fn lsp_version_of(rev: Revision) -> ScodeResult<i32> {
    let Some(next) = rev.as_u64().checked_add(1) else {
        return Err(ScodeError::new(
            ErrorCode::Encoding,
            "revision overflow converting to LSP version",
        ));
    };
    i32::try_from(next).map_err(|_| {
        ScodeError::new(
            ErrorCode::Encoding,
            format!("revision {rev} exceeds LSP version range"),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use scode_proto::{EditList, TextEdit};

    fn delta(doc: DocId, from: u64, edits: Vec<TextEdit>, full_len: u32) -> DocDelta {
        let mut list = EditList::new();
        list.extend(edits);
        DocDelta::new(
            doc,
            Revision::new(from),
            Revision::new(from + 1),
            scode_proto::ChangeOrigin::UserTyping,
            list,
            full_len,
        )
    }

    #[test]
    fn open_change_flush_versions_increase() {
        let sync = DocumentSync::new(SyncConfig::default());
        let doc = DocId::new(1);
        let opened = sync
            .did_open(doc, "file:///x.rs", "rust", "hello\n")
            .unwrap();
        assert_eq!(opened.version, 1);
        sync.did_change(&delta(doc, 0, vec![TextEdit::insert(5, "!")], 7))
            .unwrap();
        let out = sync.flush_due(Instant::now(), true).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].version, 2);
        sync.commit_flush(&out, Instant::now());
        assert_eq!(sync.text_snapshot(doc).unwrap(), "hello!\n");
        // Second change without flush-force is debounced.
        sync.did_change(&delta(doc, 1, vec![TextEdit::insert(6, "?")], 8))
            .unwrap();
        let out = sync.flush_due(Instant::now(), false).unwrap();
        assert!(out.is_empty());
        let out = sync.flush_due(Instant::now(), true).unwrap();
        assert_eq!(out[0].version, 3);
        sync.commit_flush(&out, Instant::now());
        assert!(sync.server_version(doc).unwrap() <= 4);
    }

    #[test]
    fn change_for_closed_doc_errors_and_close_drops_pending() {
        let sync = DocumentSync::new(SyncConfig::default());
        let doc = DocId::new(2);
        sync.did_open(doc, "file:///y.rs", "rust", "abc").unwrap();
        sync.did_change(&delta(doc, 0, vec![TextEdit::insert(3, "d")], 4))
            .unwrap();
        assert_eq!(sync.pending_count(doc), 1);
        sync.did_close(doc).unwrap();
        assert!(
            sync.did_change(&delta(doc, 1, vec![TextEdit::insert(4, "e")], 5))
                .is_err()
        );
        assert!(sync.flush_due(Instant::now(), true).unwrap().is_empty());
    }

    #[test]
    fn revision_gap_is_conflict() {
        let sync = DocumentSync::new(SyncConfig::default());
        let doc = DocId::new(3);
        sync.did_open(doc, "file:///z.rs", "rust", "abc").unwrap();
        let bad = delta(doc, 5, vec![TextEdit::insert(3, "x")], 4);
        assert_eq!(sync.did_change(&bad).unwrap_err().code, ErrorCode::Conflict);
        assert_eq!(sync.text_snapshot(doc).unwrap(), "abc");
    }

    #[test]
    fn full_kind_sends_full_text_rate_limited() {
        let sync = DocumentSync::new(SyncConfig::default());
        let doc = DocId::new(4);
        sync.did_open(doc, "file:///f.rs", "rust", "one\n").unwrap();
        sync.set_server_params(doc, PositionEncoding::Utf16, SyncKind::Full);
        sync.did_change(&delta(doc, 0, vec![TextEdit::insert(3, "X")], 5))
            .unwrap();
        let t0 = Instant::now();
        let out = sync.flush_due(t0, true).unwrap();
        assert_eq!(out[0].changes.len(), 1);
        assert!(out[0].changes[0].range.is_none());
        assert_eq!(out[0].changes[0].text.as_ref(), "oneX\n");
        sync.commit_flush(&out, t0);
        sync.did_change(&delta(doc, 1, vec![TextEdit::insert(4, "Y")], 6))
            .unwrap();
        // Within 150 ms and not forced: held back.
        assert!(sync.flush_due(t0, false).unwrap().is_empty());
        let out = sync.flush_due(t0, true).unwrap();
        assert_eq!(out[0].changes[0].text.as_ref(), "oneXY\n");
    }

    #[test]
    fn over_200_changes_collapses_to_full() {
        let sync = DocumentSync::new(SyncConfig::default());
        let doc = DocId::new(5);
        sync.did_open(doc, "file:///big.rs", "rust", "").unwrap();
        // 201 separate insert deltas
        for i in 0..201u32 {
            sync.did_change(&delta(
                doc,
                u64::from(i),
                vec![TextEdit::insert(i, "x")],
                i + 1,
            ))
            .unwrap();
        }
        assert_eq!(sync.pending_count(doc), 201);
        let out = sync.flush_due(Instant::now(), true).unwrap();
        assert_eq!(out[0].changes.len(), 1);
        assert!(out[0].changes[0].range.is_none());
        assert_eq!(out[0].changes[0].text.len(), 201);
    }

    #[test]
    fn c1_minimal_multi_edit_matches_sequential_server() {
        use scode_proto::LineCol;
        let sync = DocumentSync::new(SyncConfig::default());
        let doc = DocId::new(11);
        sync.did_open(doc, "file:///c1.rs", "rust", "abcd").unwrap();
        sync.did_change(&delta(
            doc,
            0,
            vec![TextEdit::insert(1, "XX"), TextEdit::insert(3, "Y")],
            7,
        ))
        .unwrap();
        let out = sync.flush_due(Instant::now(), true).unwrap();
        assert_eq!(out[0].changes.len(), 2);
        let mut server = String::from("abcd");
        for change in &out[0].changes {
            let range = change.range.as_ref().unwrap();
            let coords = DocCoords::new(&server);
            let s = coords
                .line_col_to_byte(LineCol::new(range.start.line, range.start.character))
                .unwrap() as usize;
            let e = coords
                .line_col_to_byte(LineCol::new(range.end.line, range.end.character))
                .unwrap() as usize;
            server.replace_range(s..e, &change.text);
        }
        assert_eq!(server, "aXXbcYd");
        assert_eq!(server, sync.text_snapshot(doc).unwrap());
    }

    #[test]
    fn h1_flush_due_is_peek_until_commit() {
        let sync = DocumentSync::new(SyncConfig::default());
        let doc = DocId::new(12);
        sync.did_open(doc, "file:///h1.rs", "rust", "hello\n")
            .unwrap();
        sync.did_change(&delta(doc, 0, vec![TextEdit::insert(5, "!")], 7))
            .unwrap();
        let out = sync.flush_due(Instant::now(), true).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(
            sync.pending_count(doc),
            1,
            "flush_due must not discard pending before send succeeds"
        );
        assert_eq!(sync.server_version(doc), Some(1));
    }

    #[test]
    fn l5_gated_branch_validates_full_len_utf16() {
        let big = "x".repeat(LARGE_FILE_BYTES + 1);
        let sync = DocumentSync::new(SyncConfig::default());
        let doc = DocId::new(13);
        sync.did_open(doc, "file:///big.rs", "rust", &big).unwrap();
        let bad = delta(
            doc,
            0,
            vec![TextEdit::insert((LARGE_FILE_BYTES + 1) as u32, "y")],
            5,
        );
        let r = sync.did_change(&bad);
        assert!(
            r.is_err() && r.as_ref().unwrap_err().code == ErrorCode::Conflict,
            "gated branch must validate full_len_utf16: {r:?}"
        );
        assert_eq!(sync.text_snapshot(doc).unwrap().len(), big.len());
    }

    #[test]
    fn l8_debounce_counts_from_last_edit() {
        let sync = DocumentSync::new(SyncConfig::default());
        let doc = DocId::new(14);
        sync.did_open(doc, "file:///l8.rs", "rust", "abc\n")
            .unwrap();
        sync.did_change(&delta(doc, 0, vec![TextEdit::insert(3, "d")], 5))
            .unwrap();
        std::thread::sleep(Duration::from_millis(90));
        sync.did_change(&delta(doc, 1, vec![TextEdit::insert(4, "e")], 6))
            .unwrap();
        let out = sync.flush_due(Instant::now(), false).unwrap();
        assert!(
            out.is_empty(),
            "75ms debounce must count from last edit, not first: {out:?}"
        );
    }

    #[test]
    fn large_file_gate() {
        assert!(sync_enabled_for_size(1024, false));
        assert!(!sync_enabled_for_size(LARGE_FILE_BYTES + 1, false));
        assert!(sync_enabled_for_size(LARGE_FILE_BYTES + 1, true));
        assert!(!sync_enabled_for_size(MAX_FILE_BYTES + 1, true));
    }

    #[derive(Debug, Clone)]
    enum SyncAction {
        Open,
        Change(u32),
        Close,
    }

    proptest! {
        /// LspSync mirror (sync_versions): random Open/Change/Close;
        /// ServerNotAhead (sent version <= client rev + 1) and never
        /// a change for a closed doc.
        #[test]
        fn sync_versions(actions in proptest::collection::vec(
            prop_oneof![
                Just(SyncAction::Open),
                (0u32..12u32).prop_map(SyncAction::Change),
                Just(SyncAction::Close),
            ], 0..24)) {
            let sync = DocumentSync::new(SyncConfig::default());
            let doc = DocId::new(9);
            let mut open = false;
            let mut rev: u64 = 0;
            let mut text = String::from("abcd\nabcd\n");
            let mut last_sent: i32 = 0;
            for action in actions {
                match action {
                    SyncAction::Open => {
                        let r = sync.did_open(doc, "file:///p.rs", "rust", &text);
                        if open {
                            prop_assert!(r.is_err());
                        } else {
                            prop_assert!(r.is_ok());
                            open = true;
                            rev = 0;
                            last_sent = 1;
                        }
                    }
                    SyncAction::Change(rel) => {
                        let pos = rel.min(text.len() as u32);
                        let d = delta(doc, rev, vec![TextEdit::insert(pos, "x")], text.len() as u32 + 1);
                        let r = sync.did_change(&d);
                        if open {
                            prop_assert!(r.is_ok(), "change on open doc failed: {:?}", r.err());
                            text.insert(pos as usize, 'x');
                            rev += 1;
                            let out = sync.flush_due(Instant::now(), true).unwrap();
                            prop_assert_eq!(out.len(), 1);
                            prop_assert!(out[0].version > last_sent);
                            prop_assert!(out[0].version <= (rev as i32) + 1);
                            sync.commit_flush(&out, Instant::now());
                            last_sent = out[0].version;
                            prop_assert_eq!(sync.server_version(doc).unwrap(), last_sent);
                            prop_assert_eq!(sync.text_snapshot(doc).unwrap(), text.clone());
                        } else {
                            prop_assert!(r.is_err(), "change for closed doc must fail");
                        }
                    }
                    SyncAction::Close => {
                        let r = sync.did_close(doc);
                        if open {
                            prop_assert!(r.is_ok());
                            open = false;
                            prop_assert!(sync.flush_due(Instant::now(), true).unwrap().is_empty());
                        } else {
                            prop_assert!(r.is_err());
                        }
                    }
                }
            }
        }
    }

    proptest! {
        /// C1 text oracle: a server applying the flushed
        /// contentChanges sequentially (real LSP semantics) must
        /// end with the mirrored text, for multi-edit deltas in
        /// both encodings over multibyte text.
        #[test]
        fn c1_multi_edit_text_oracle(
            seed in prop::collection::vec(
                prop_oneof![Just('a'), Just('b'), Just('\u{e9}'), Just('\u{1f980}'), Just('\u{4e2d}')],
                1..10usize),
            picks in prop::collection::vec((0u32..24, 0u8..4), 1..6),
            enc_utf8 in any::<bool>(),
        ) {
            use scode_proto::{LineCol, LineColByte};
            let initial: String = seed.into_iter().collect();
            // Valid utf16 char-boundary offsets only (never split
            // a surrogate pair); inclusive of end-of-text.
            let mut bounds: Vec<u32> = vec![0];
            let mut acc: u32 = 0;
            for ch in initial.chars() {
                acc += ch.len_utf16() as u32;
                bounds.push(acc);
            }
            let total = acc;
            let mut offsets: Vec<(u32, u32)> = picks
                .iter()
                .map(|(p, _)| {
                    let idx = (*p as usize) % bounds.len();
                    let start = bounds[idx];
                    let next = if idx + 1 < bounds.len() {
                        bounds[idx + 1]
                    } else {
                        start
                    };
                    (start, next)
                })
                .collect();
            offsets.sort_unstable();
            offsets.dedup_by_key(|(start, _)| *start);
            let mut edits: Vec<TextEdit> = Vec::new();
            for (idx, (off, next)) in offsets.iter().enumerate() {
                let kind = picks.get(idx).map_or(0, |(_, k)| *k);
                if kind == 3 && *off < total {
                    edits.push(TextEdit::replace(*off, *next, "Y").unwrap());
                } else {
                    let ins = match kind {
                        0 => "X",
                        1 => "\u{e9}",
                        2 => "\u{1f980}",
                        _ => "Z",
                    };
                    edits.push(TextEdit::insert(*off, ins));
                }
            }
            if edits.is_empty() {
                return Ok(());
            }
            let expected = apply_edits_to_string(&initial, &edits).unwrap();
            let full_len = DocCoords::new(&expected).len_utf16();
            let sync = DocumentSync::new(SyncConfig::default());
            let doc = DocId::new(15);
            sync.did_open(doc, "file:///oracle.rs", "rust", &initial).unwrap();
            let enc = if enc_utf8 { PositionEncoding::Utf8 } else { PositionEncoding::Utf16 };
            sync.set_server_params(doc, enc, SyncKind::Incremental);
            let mut list = scode_proto::EditList::new();
            list.extend(edits);
            let d = DocDelta::new(doc, Revision::ZERO, Revision::new(1),
                scode_proto::ChangeOrigin::UserTyping, list, full_len);
            prop_assert!(sync.did_change(&d).is_ok());
            let out = sync.flush_due(Instant::now(), true).unwrap();
            prop_assert_eq!(out.len(), 1);
            let mut server = initial.clone();
            for change in &out[0].changes {
                if let Some(range) = &change.range {
                    let coords = DocCoords::new(&server);
                    let to_byte = |line: u32, ch: u32| -> ScodeResult<u32> {
                        match enc {
                            PositionEncoding::Utf16 => coords.line_col_to_byte(LineCol::new(line, ch)),
                            PositionEncoding::Utf8 => coords.line_col_byte_to_byte(LineColByte { line, column_byte: ch }),
                        }
                    };
                    let s = to_byte(range.start.line, range.start.character);
                    let e = to_byte(range.end.line, range.end.character);
                    prop_assert!(s.is_ok() && e.is_ok(), "server range oob: {s:?} {e:?} range={range:?} server={server:?}");
                    let (s, e) = (s.unwrap() as usize, e.unwrap() as usize);
                    prop_assert!(s <= e && e <= server.len() && server.is_char_boundary(s) && server.is_char_boundary(e));
                    server.replace_range(s..e, &change.text);
                } else {
                    server = (*change.text).to_string();
                }
            }
            prop_assert_eq!(server.clone(), expected.clone());
            prop_assert_eq!(sync.text_snapshot(doc).unwrap(), expected);
        }
    }
}
