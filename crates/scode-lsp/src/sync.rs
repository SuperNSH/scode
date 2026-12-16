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

use crate::positions::{PositionEncoding, utf16_offset_to_lsp_fast};
use lsp_types::Range as LspRange;
use parking_lot::Mutex;
use scode_doc::{DocCoords, Rope, apply_edits_to_rope};
use scode_proto::{
    DocDelta, DocId, EditList, ErrorCode, Revision, ScodeError, ScodeResult, TextEdit,
    coalesce_edits,
};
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

pub(crate) fn canonical_document_uri(uri: &str) -> ScodeResult<Box<str>> {
    match uri.parse::<lsp_types::Url>() {
        Ok(parsed) => Ok(parsed.to_string().into_boxed_str()),
        Err(err) => Err(ScodeError::new(
            ErrorCode::Lsp,
            format!("invalid document uri {uri}: {err}"),
        )
        .with_detail(err.to_string())),
    }
}

pub(crate) fn canonical_or_verbatim_uri(uri: &str) -> String {
    match uri.parse::<lsp_types::Url>() {
        Ok(parsed) => parsed.to_string(),
        Err(_) => uri.to_string(),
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
    pub text: Arc<str>,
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

/// One queued content change, tagged with the LSP version of
/// the delta that produced it. The tag is what makes prefix
/// commit possible (F1): committing a peeked flush drops
/// exactly the entries with version <= the flushed version and
/// leaves edits that landed after the peek untouched.
struct PendingChange {
    version: i32,
    change: ContentChangeOut,
}

fn rope_to_arc_text(rope: &Rope) -> Arc<str> {
    Arc::from(rope.to_string())
}

struct DocState {
    uri: Box<str>,
    language_id: Box<str>,
    coords: Arc<DocCoords>,
    client_rev: Revision,
    server_version: i32,
    pending: Vec<PendingChange>,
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
    /// Uri -> DocId index for commit lookups (F1 prefix
    /// commit no longer scans every document per change).
    /// Lock order: uri_index before docs, never nested the
    /// other way.
    uri_index: Mutex<HashMap<Box<str>, DocId>>,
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
            uri_index: Mutex::new(HashMap::new()),
        }
    }

    fn doc_for_uri(&self, uri: &str) -> Option<DocId> {
        self.uri_index.lock().get(uri).copied()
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
    /// Re-opening a live DocId is E_CONFLICT, as is opening a
    /// canonical URI held by another DocId; a closed document's
    /// URI may be reopened. An invalid document URI is E_LSP and
    /// leaves no document state behind. A parseable URI is stored
    /// in its canonical serialized form, so didOpen, didChange
    /// and didClose carry the same string.
    pub fn did_open(
        &self,
        doc: DocId,
        uri: &str,
        language_id: &str,
        text: &str,
    ) -> ScodeResult<DidOpenOut> {
        let canonical = canonical_document_uri(uri)?;
        let enabled = sync_enabled_for_size(text.len(), self.config.large_file_opt_in);
        let state = DocState {
            uri: canonical.clone(),
            language_id: language_id.into(),
            coords: Arc::new(DocCoords::new(text)),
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
        let mut index = self.uri_index.lock();
        if let Some(other) = index.get(canonical.as_ref())
            && *other != doc
        {
            return Err(ScodeError::conflict(format!(
                "uri {canonical} already open as {other}"
            )));
        }
        let mut guard = self.docs.lock();
        if guard.contains_key(&doc) {
            return Err(ScodeError::conflict(format!(
                "document {doc} is already open"
            )));
        }
        guard.insert(doc, state);
        index.insert(canonical.clone(), doc);
        Ok(DidOpenOut {
            uri: canonical,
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
            text: st.coords.rope().to_string().into_boxed_str(),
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
            let mut rope = st.coords.rope().clone();
            apply_edits_to_rope(&mut rope, delta.edits_slice())?;
            let mirrored_len = u32::try_from(rope.len_utf16_cu()).unwrap_or(u32::MAX);
            if mirrored_len != delta.full_len_utf16 {
                return Err(ScodeError::conflict(format!(
                    "delta full_len_utf16 {} != mirrored length {}",
                    delta.full_len_utf16, mirrored_len
                )));
            }
            let new_coords = Arc::new(st.coords.apply_edit(rope, delta.edits_slice()));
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
        // M2: coalesce adjacent edits before descending
        // conversion. Adjacent spans at a line-break boundary
        // can change line indices when applied descending
        // (an inserted `\n` merging with a preceding `\r` into
        // `\r\n` swallows the break when the earlier replace
        // lands), silently diverging the server mirror. The
        // clone+coalesce runs only on the adjacent fast-path
        // miss; disjoint edits keep the zero-copy slice.
        let mut coalesced_edits = EditList::new();
        let source_edits: &[TextEdit] = if st.kind == SyncKind::Incremental
            && delta
                .edits_slice()
                .windows(2)
                .any(|pair| pair[0].end_utf16 == pair[1].start_utf16)
        {
            coalesced_edits.extend(delta.edits_slice().iter().cloned());
            coalesce_edits(&mut coalesced_edits);
            &coalesced_edits[..]
        } else {
            delta.edits_slice()
        };
        let mut converted: Vec<ContentChangeOut> = Vec::with_capacity(source_edits.len());
        if st.kind == SyncKind::Incremental {
            for edit in source_edits.iter().rev() {
                let range = LspRange {
                    start: utf16_offset_to_lsp_fast(edit.start_utf16, &old_coords, st.encoding)?,
                    end: utf16_offset_to_lsp_fast(edit.end_utf16, &old_coords, st.encoding)?,
                };
                converted.push(ContentChangeOut {
                    range: Some(range),
                    text: Arc::clone(&edit.new_text),
                });
            }
        }
        // M2: mirror and server convert from the same (possibly
        // coalesced) edit list, so they cannot diverge here.
        let mut rope = old_coords.rope().clone();
        apply_edits_to_rope(&mut rope, source_edits)?;
        let mirrored_len = u32::try_from(rope.len_utf16_cu()).unwrap_or(u32::MAX);
        if mirrored_len != delta.full_len_utf16 {
            return Err(ScodeError::conflict(format!(
                "delta full_len_utf16 {} != mirrored length {}",
                delta.full_len_utf16, mirrored_len
            )));
        }
        let new_coords = Arc::new(old_coords.apply_edit(rope, source_edits));
        let lsp_version = lsp_version_of(delta.to)?;
        // L8: debounce counts from the LAST edit (060 section 5),
        // so every change restarts the window.
        st.pending_since = Some(Instant::now());
        match st.kind {
            SyncKind::Incremental => {
                for change in converted {
                    st.pending.push(PendingChange {
                        version: lsp_version,
                        change,
                    });
                }
            }
            SyncKind::Full => {
                // Ranges discarded; flush sends full text. One
                // placeholder per kind, retagged to the newest
                // version so a late prefix commit can tell a
                // newer pending full send from a covered one.
                match st.pending.first_mut() {
                    Some(ph) => {
                        ph.version = lsp_version;
                    }
                    None => {
                        st.pending.push(PendingChange {
                            version: lsp_version,
                            change: ContentChangeOut {
                                range: None,
                                text: Arc::from(""),
                            },
                        });
                    }
                }
            }
            SyncKind::None => {}
        }
        st.pending_version = lsp_version;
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
    ///
    /// Serialization contract (W13 owner note): callers must
    /// serialize peek + send + commit_flush against concurrent
    /// flushers — two unserialized peekers would both send the
    /// same flattened batch. The client serializes under its
    /// flush_lock; direct users must do the same.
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
                        text: rope_to_arc_text(st.coords.rope()),
                    }],
                });
                continue;
            }
            // Incremental.
            let changes = if st.pending.len() > self.config.max_changes {
                vec![ContentChangeOut {
                    range: None,
                    text: rope_to_arc_text(st.coords.rope()),
                }]
            } else {
                st.pending.iter().map(|p| p.change.clone()).collect()
            };
            out.push(DidChangeOut {
                uri: st.uri.clone(),
                version: st.pending_version,
                changes,
            });
        }
        Ok(out)
    }

    /// Commits a flushed notification (peeked via flush_due)
    /// for exactly the notifications the
    /// caller successfully enqueued: server_version advances to
    /// the flushed version and only pending entries with
    /// version <= the flushed version are dropped (F1 prefix
    /// commit). Edits that landed after the peek/take stay
    /// pending for the next flush; a second commit of the same
    /// version is a no-op. Notifications not committed stay
    /// pending and will be peeked again by the next flush_due.
    pub fn commit_flush(&self, flushed: &[DidChangeOut], now: Instant) {
        for change in flushed {
            let Some(doc) = self.doc_for_uri(change.uri.as_ref()) else {
                continue;
            };
            let mut guard = self.docs.lock();
            let Some(st) = guard.get_mut(&doc) else {
                continue;
            };
            if change.version <= st.server_version {
                continue;
            }
            if change.version > st.pending_version {
                continue;
            }
            st.server_version = change.version;
            if st.kind == SyncKind::Full {
                st.last_full_sent = Some(now);
            }
            if st.kind == SyncKind::Full {
                // Single placeholder retagged to the newest
                // edit: drop it only when this commit covers it.
                if st
                    .pending
                    .first()
                    .is_some_and(|p| p.version <= change.version)
                {
                    st.pending.clear();
                    st.pending_since = None;
                }
                continue;
            }
            let cut = st
                .pending
                .iter()
                .position(|p| p.version > change.version)
                .unwrap_or(st.pending.len());
            st.pending.drain(..cut);
            if st.pending.is_empty() {
                st.pending_since = None;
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
            .any(|st| st.enabled && st.kind != SyncKind::None && !st.pending.is_empty())
    }

    /// Time until the next notification becomes due under the
    /// debounce/full-interval rules (None when nothing is
    /// pending). Used by the client flush timer to sleep until
    /// the deadline instead of polling a fixed interval
    /// (W9 opt #5). An overdue pending entry reports the
    /// debounce as a retry floor instead of zero (W13 M1): the
    /// timer would otherwise floor-at-1ms-spin on pending that
    /// no flush can commit (no Ready server), peek-cloning it
    /// every iteration. A positive not-yet-due delay stays exact.
    #[must_use]
    pub fn next_flush_delay(&self, now: Instant) -> Option<Duration> {
        let mut best: Option<Duration> = None;
        for st in self.docs.lock().values() {
            if !st.enabled || st.kind == SyncKind::None {
                continue;
            }
            if st.pending.is_empty() {
                continue;
            }
            let mut ready = match st.pending_since {
                Some(since) => since + self.config.debounce,
                None => now,
            };
            if st.kind == SyncKind::Full
                && let Some(last) = st.last_full_sent
            {
                let full_ready = last + self.config.full_interval;
                if full_ready > ready {
                    ready = full_ready;
                }
            }
            let mut delay = ready.saturating_duration_since(now);
            if delay.is_zero() {
                // Overdue (W13 M1): report the debounce retry
                // floor, never zero, so the timer cannot spin.
                delay = self.config.debounce;
            }
            match best {
                Some(b) if b <= delay => {}
                _ => {
                    best = Some(delay);
                }
            }
        }
        best
    }

    /// Negotiated encoding currently recorded for a document.
    #[must_use]
    pub fn encoding_of(&self, doc: DocId) -> Option<PositionEncoding> {
        self.docs.lock().get(&doc).map(|st| st.encoding)
    }

    /// LSP version of the current mirrored text (client
    /// revision + 1): a didOpen carrying the current text
    /// covers every edit up to this version.
    #[must_use]
    pub fn text_version_of(&self, doc: DocId) -> Option<i32> {
        let rev = self.docs.lock().get(&doc).map(|st| st.client_rev)?;
        lsp_version_of(rev).ok()
    }

    pub(crate) fn validate_rename_uri(&self, doc: DocId, new_uri: &str) -> ScodeResult<Box<str>> {
        let canonical = canonical_document_uri(new_uri)?;
        let index = self.uri_index.lock();
        if let Some(other) = index.get(canonical.as_ref())
            && *other != doc
        {
            return Err(ScodeError::conflict(format!(
                "uri {canonical} already open as {other}"
            )));
        }
        let known = self.docs.lock().contains_key(&doc);
        if !known {
            return Err(ScodeError::new(
                ErrorCode::NotFound,
                format!("rename_uri for unopened document {doc}"),
            ));
        }
        Ok(canonical)
    }

    /// Re-points an open document at a new URI (rename), preserving
    /// revision/version state (W13 `didRenameFiles` wrapper). The
    /// caller sends the notification; this updates the mirrors.
    /// Unknown docs are `E_NOT_FOUND`; a new URI held by another
    /// open doc is `E_CONFLICT`; an unparseable new URI is
    /// `E_LSP` exactly as at open. A parseable new URI is stored
    /// in its canonical serialized form. On any error nothing is
    /// mutated.
    pub fn rename_uri(&self, doc: DocId, new_uri: &str) -> ScodeResult<()> {
        let canonical = canonical_document_uri(new_uri)?;
        let mut index = self.uri_index.lock();
        if let Some(other) = index.get(canonical.as_ref())
            && *other != doc
        {
            return Err(ScodeError::conflict(format!(
                "uri {canonical} already open as {other}"
            )));
        }
        let mut guard = self.docs.lock();
        let Some(st) = guard.get_mut(&doc) else {
            return Err(ScodeError::new(
                ErrorCode::NotFound,
                format!("rename_uri for unopened document {doc}"),
            ));
        };
        let old_uri = st.uri.clone();
        st.uri = canonical.clone();
        index.remove(old_uri.as_ref());
        index.insert(canonical, doc);
        Ok(())
    }

    /// Closes a document, dropping its pending changes. Returns
    /// the didClose parameters; unknown docs are E_NOT_FOUND.
    pub fn did_close(&self, doc: DocId) -> ScodeResult<DidCloseOut> {
        let mut index = self.uri_index.lock();
        let removed = self.docs.lock().remove(&doc);
        match removed {
            Some(st) => {
                index.remove(st.uri.as_ref());
                Ok(DidCloseOut { uri: st.uri })
            }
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
                        Some(st.coords.rope().to_string().into_boxed_str())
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
        self.docs
            .lock()
            .get(&doc)
            .map(|st| st.coords.rope().to_string())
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
            if st.enabled && st.coords.len_bytes() > LARGE_FILE_BYTES {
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
    use scode_doc::apply_edits_to_string;
    use scode_proto::{EditList, LineCol, TextEdit};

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
    fn w50_h01_rejected_did_change_leaves_installed_coords_unchanged() {
        let text = "alpha\nbbbbb\nccccc\nddddd\neeeee\n";
        let sync = DocumentSync::new(SyncConfig::default());
        let doc = DocId::new(50);
        sync.did_open(doc, "file:///w50.rs", "rust", text).unwrap();
        let installed = sync.coords(doc).unwrap();
        assert_eq!(installed.line_col_to_byte(LineCol::new(2, 2)), Ok(14));
        assert_eq!(installed.byte_to_line_col(14), Ok(LineCol::new(2, 2)));
        let retained = sync.coords(doc).unwrap();
        let len_utf16 = installed.len_utf16();
        let bad = delta(doc, 0, vec![TextEdit::insert(0, "y")], len_utf16 + 999);
        assert_eq!(sync.did_change(&bad).unwrap_err().code, ErrorCode::Conflict);
        let after = sync.coords(doc).unwrap();
        assert_eq!(after.line_col_to_byte(LineCol::new(2, 2)), Ok(14));
        assert_eq!(retained.line_col_to_byte(LineCol::new(2, 2)), Ok(14));
        assert_eq!(sync.text_snapshot(doc).unwrap(), text);
        let good = delta(doc, 0, vec![TextEdit::insert(0, "x")], len_utf16 + 1);
        sync.did_change(&good).unwrap();
        assert_eq!(
            sync.coords(doc)
                .unwrap()
                .line_col_to_byte(LineCol::new(2, 2)),
            Ok(15)
        );
        assert_eq!(retained.line_col_to_byte(LineCol::new(2, 2)), Ok(14));
        assert_eq!(
            sync.text_snapshot(doc).unwrap(),
            "xalpha\nbbbbb\nccccc\nddddd\neeeee\n"
        );
    }

    /// W15 M4 regression (red on pre-fix code): a conflicted
    /// rename_uri must leave both docs' URIs (and the index)
    /// untouched. Pre-fix `uri_of(A)` showed B after the Err.
    #[test]
    fn w15_m4_rename_uri_conflict_leaves_state_unchanged() {
        let sync = DocumentSync::new(SyncConfig::default());
        let (a, b) = (DocId::new(41), DocId::new(42));
        sync.did_open(a, "file:///a.rs", "rust", "a\n").unwrap();
        sync.did_open(b, "file:///b.rs", "rust", "b\n").unwrap();
        let err = sync.rename_uri(a, "file:///b.rs").unwrap_err();
        assert_eq!(err.code, ErrorCode::Conflict, "{err:?}");
        assert_eq!(
            sync.uri_of(a).as_deref(),
            Some("file:///a.rs"),
            "W15 M4 regression: uri_of(A) corrupted to held URI after failed rename"
        );
        assert_eq!(sync.uri_of(b).as_deref(), Some("file:///b.rs"));
        assert_eq!(sync.doc_for_uri("file:///a.rs"), Some(a));
        assert_eq!(sync.doc_for_uri("file:///b.rs"), Some(b));
        // A later valid rename still works.
        sync.rename_uri(a, "file:///a2.rs").unwrap();
        assert_eq!(sync.uri_of(a).as_deref(), Some("file:///a2.rs"));
        assert_eq!(sync.doc_for_uri("file:///a2.rs"), Some(a));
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

    /// F1 (W9 HIGH): a late commit of a peeked flush must drop
    /// only the peeked prefix. An edit landing between peek and
    /// commit stays pending; the next flush must NOT resend the
    /// already-enqueued first edit.
    #[test]
    fn f1_late_commit_drops_only_peeked_prefix() {
        use scode_proto::LineCol;
        let sync = DocumentSync::new(SyncConfig::default());
        let doc = DocId::new(21);
        sync.did_open(doc, "file:///f1.rs", "rust", "abcd").unwrap();
        let e1 = vec![TextEdit::insert(1, "XX")];
        sync.did_change(&delta(doc, 0, e1.clone(), 6)).unwrap();
        let peek1 = sync.flush_due(Instant::now(), true).unwrap();
        assert_eq!(peek1.len(), 1);
        assert_eq!(peek1[0].version, 2);
        // Edits land AFTER the peek, BEFORE the commit.
        let e2 = vec![TextEdit::insert(4, "Y")];
        sync.did_change(&delta(doc, 1, e2, 7)).unwrap();
        let e3 = vec![TextEdit::insert(7, "Z")];
        sync.did_change(&delta(doc, 2, e3, 8)).unwrap();
        sync.commit_flush(&peek1, Instant::now());
        assert_eq!(
            sync.server_version(doc),
            Some(2),
            "late commit must advance server_version to the peeked version"
        );
        assert_eq!(
            sync.pending_count(doc),
            2,
            "only the peeked prefix may be dropped; newer edits stay pending"
        );
        let peek2 = sync.flush_due(Instant::now(), true).unwrap();
        assert_eq!(peek2.len(), 1);
        assert_eq!(peek2[0].version, 4);
        assert_eq!(
            peek2[0].changes.len(),
            2,
            "second flush must carry only the post-peek edits, not resend the first"
        );
        // Sequential server oracle over peek1 ++ peek2.
        let mut server = String::from("abcd");
        for change in peek1[0].changes.iter().chain(peek2[0].changes.iter()) {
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
        assert_eq!(server, "aXXbYcdZ");
        assert_eq!(server, sync.text_snapshot(doc).unwrap());
        sync.commit_flush(&peek2, Instant::now());
        assert_eq!(sync.pending_count(doc), 0);
        assert!(sync.flush_due(Instant::now(), true).unwrap().is_empty());
    }

    /// F1 Full-kind: a late commit advances to the peeked version
    /// and keeps the newer full-text placeholder pending.
    #[test]
    fn f1_full_kind_late_commit_keeps_newer_pending() {
        let sync = DocumentSync::new(SyncConfig::default());
        let doc = DocId::new(22);
        sync.did_open(doc, "file:///f1f.rs", "rust", "one\n")
            .unwrap();
        sync.set_server_params(doc, PositionEncoding::Utf16, SyncKind::Full);
        sync.did_change(&delta(doc, 0, vec![TextEdit::insert(3, "X")], 5))
            .unwrap();
        let peek1 = sync.flush_due(Instant::now(), true).unwrap();
        assert_eq!(peek1[0].changes[0].text.as_ref(), "oneX\n");
        sync.did_change(&delta(doc, 1, vec![TextEdit::insert(4, "Y")], 6))
            .unwrap();
        sync.commit_flush(&peek1, Instant::now());
        assert_eq!(
            sync.server_version(doc),
            Some(2),
            "late Full commit must advance to the peeked version"
        );
        assert!(
            sync.any_pending(),
            "newer Full edit must stay pending after a late prefix commit"
        );
        let peek2 = sync.flush_due(Instant::now(), true).unwrap();
        assert_eq!(peek2[0].version, 3);
        assert_eq!(peek2[0].changes[0].text.as_ref(), "oneXY\n");
        sync.commit_flush(&peek2, Instant::now());
        assert_eq!(sync.pending_count(doc), 0);
    }

    /// M1 (W11 MED): any_pending must reflect queued changes,
    /// not merely open enabled documents. With zero pending the
    /// flush timer must be able to terminate.
    #[test]
    fn m1_any_pending_false_when_no_pending_changes() {
        let sync = DocumentSync::new(SyncConfig::default());
        let doc = DocId::new(31);
        sync.did_open(doc, "file:///m1.rs", "rust", "abc\n")
            .unwrap();
        assert_eq!(sync.pending_count(doc), 0);
        assert!(
            !sync.any_pending(),
            "any_pending must be false with zero pending changes"
        );
        assert_eq!(sync.next_flush_delay(Instant::now()), None);
        sync.did_change(&delta(doc, 0, vec![TextEdit::insert(3, "d")], 5))
            .unwrap();
        assert!(sync.any_pending(), "queued edit must count as pending");
        let out = sync.flush_due(Instant::now(), true).unwrap();
        sync.commit_flush(&out, Instant::now());
        assert_eq!(sync.pending_count(doc), 0);
        assert!(
            !sync.any_pending(),
            "any_pending must be false again after commit drains pending"
        );
        // Full-kind placeholders live in pending, so the restored
        // pending check must still cover them.
        let doc2 = DocId::new(32);
        sync.did_open(doc2, "file:///m1f.rs", "rust", "one\n")
            .unwrap();
        sync.set_server_params(doc2, PositionEncoding::Utf16, SyncKind::Full);
        assert!(
            !sync.any_pending(),
            "Full doc with no pending must be false"
        );
        sync.did_change(&delta(doc2, 0, vec![TextEdit::insert(3, "X")], 5))
            .unwrap();
        assert!(sync.any_pending(), "Full placeholder must count as pending");
        let out = sync.flush_due(Instant::now(), true).unwrap();
        sync.commit_flush(&out, Instant::now());
        assert!(!sync.any_pending(), "Full pending must clear after commit");
    }

    /// M1 (W13 MED): overdue-but-unflushable pending must not
    /// yield a zero next_flush_delay (the client timer floored
    /// that to a 1 ms spin, peek-cloning pending each iteration
    /// forever). Overdue returns the debounce as the retry
    /// floor; a not-yet-due delay stays exact and positive.
    #[test]
    fn w14_m1_overdue_pending_reports_debounce_not_zero() {
        let cfg = SyncConfig {
            debounce: Duration::from_millis(30),
            ..SyncConfig::default()
        };
        let sync = DocumentSync::new(cfg);
        let doc = DocId::new(34);
        sync.did_open(doc, "file:///w14m1.rs", "rust", "abc\n")
            .unwrap();
        sync.did_change(&delta(doc, 0, vec![TextEdit::insert(3, "d")], 5))
            .unwrap();
        let soon = sync
            .next_flush_delay(Instant::now())
            .expect("pending must have a delay");
        assert!(
            soon > Duration::ZERO && soon <= Duration::from_millis(30),
            "not-yet-due delay must stay exact and positive, got {soon:?}"
        );
        let overdue = sync.next_flush_delay(Instant::now() + Duration::from_secs(10));
        assert_eq!(
            overdue,
            Some(Duration::from_millis(30)),
            "overdue pending must report the debounce floor, not zero"
        );
    }

    /// M2 (W11 MED): adjacent edits at a CR boundary must not
    /// diverge the server mirror. Pre-edit `Z\u{e9}\rX` with
    /// edits [1-3 -> "Y"], [3-3 -> "\nQ"] mirrors to
    /// `ZY\nQX`; descending conversion without coalescing
    /// inserts the `\n` first (merging `\r\n`) and the earlier
    /// replace then swallows it, yielding `ZYQX` on the server.
    #[test]
    fn m2_adjacent_edits_at_cr_boundary_match_sequential_server() {
        use scode_proto::{LineCol, LineColByte};
        for enc in [PositionEncoding::Utf8, PositionEncoding::Utf16] {
            let initial = "Z\u{e9}\rX";
            let sync = DocumentSync::new(SyncConfig::default());
            let doc = DocId::new(33);
            sync.did_open(doc, "file:///m2.rs", "rust", initial)
                .unwrap();
            sync.set_server_params(doc, enc, SyncKind::Incremental);
            sync.did_change(&delta(
                doc,
                0,
                vec![
                    TextEdit::replace(1, 3, "Y").unwrap(),
                    TextEdit::insert(3, "\nQ"),
                ],
                5,
            ))
            .unwrap();
            assert_eq!(sync.text_snapshot(doc).unwrap(), "ZY\nQX");
            let out = sync.flush_due(Instant::now(), true).unwrap();
            assert_eq!(out.len(), 1);
            let mut server = initial.to_string();
            for change in &out[0].changes {
                let range = change.range.as_ref().unwrap();
                let coords = DocCoords::new(&server);
                let to_byte = |line: u32, ch: u32| -> ScodeResult<u32> {
                    match enc {
                        PositionEncoding::Utf16 => coords.line_col_to_byte(LineCol::new(line, ch)),
                        PositionEncoding::Utf8 => coords.line_col_byte_to_byte(LineColByte {
                            line,
                            column_byte: ch,
                        }),
                    }
                };
                let s = to_byte(range.start.line, range.start.character).unwrap() as usize;
                let e = to_byte(range.end.line, range.end.character).unwrap() as usize;
                server.replace_range(s..e, &change.text);
            }
            assert_eq!(
                server,
                sync.text_snapshot(doc).unwrap(),
                "sequential server must match mirror for adjacent CR-boundary edits ({enc:?})"
            );
            assert_eq!(
                out[0].changes.len(),
                1,
                "adjacent edits must coalesce into one content change ({enc:?})"
            );
        }
    }
}
