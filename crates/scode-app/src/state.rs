//! Internal single-writer state: one `parking_lot::Mutex<AppState>`;
//! the tokio runtime is owned by `App` for LSP only. The app never
//! owns document text beyond the `scode-doc` mirror: the Editor
//! owns the buffer and undo (030 section 4, 040 section 9).

use crate::types::{
    AppEvent, DocHandle, LargeFileMode, LspConsentInfo, ProjectHandle, RecentProject,
    RecipeFileStatus, SearchHandle, Settings, TabState,
};
use scode_doc::ShadowDoc;
use scode_index::{EngineId, FileIndex, WatchHandle};
use scode_lsp::client::Client;
use scode_lsp::router::Recipes;
use scode_lsp::server::ServerStatus;
use scode_proto::{
    ByteChange, ByteRange, DocDelta, DocId, DocumentSink, DocumentSource, EditBatch, EditList,
    LineCol, LineColByte, Revision, ScodeError, ScodeResult, Subscription, TextEdit, TextSnapshot,
};
use scode_syntax::{Document, Registry};
use scode_workspace::{
    Decoded, DocFileState, EffectiveSettings, Encoding, Eol, FileSystem, Metadata, SettingsLayers,
    StoragePaths, TrustStore, Watcher,
};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::Receiver;

/// Encoding/EOL template of a decoded file, preserved across saves.
#[derive(Clone, Debug)]
pub(crate) struct EncodingInfo {
    pub encoding: Encoding,
    pub bom: bool,
    pub lossy: bool,
    pub eol: Eol,
    pub dominant_eol: Eol,
    pub guessed_label: Option<String>,
}

impl EncodingInfo {
    pub(crate) fn from_decoded(d: &Decoded) -> Self {
        Self {
            encoding: d.encoding,
            bom: d.bom,
            lossy: d.lossy,
            eol: d.eol,
            dominant_eol: d.dominant_eol,
            guessed_label: d.guessed_label.clone(),
        }
    }
    /// Decoded template carrying `text` for re-encoding on save.
    pub(crate) fn decoded_with(&self, text: String) -> Decoded {
        Decoded {
            text,
            encoding: self.encoding,
            lossy: self.lossy,
            bom: self.bom,
            eol: self.eol,
            dominant_eol: self.dominant_eol,
            guessed_label: self.guessed_label.clone(),
        }
    }
    /// The concrete EOL used on save (dominant for `Mixed`).
    pub(crate) fn save_eol(&self) -> Eol {
        if self.dominant_eol == Eol::Mixed {
            Eol::Lf
        } else {
            self.dominant_eol
        }
    }
}

/// Snapshot of a file's on-disk identity (W20-L4). The
/// debouncer emits no file-id (its FileIdMap is internal),
/// so the app carries this snapshot itself: workspace
/// Metadata (dev/ino/birth) captured whenever the doc's
/// path content is observed. A rename preserves all three
/// fields; a delete+create does not (birth differs even
/// where the inode number is immediately reused). Fields
/// are compared only where both sides know them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FileIdentity {
    pub dev: Option<u64>,
    pub ino: Option<u64>,
    pub created: Option<std::time::SystemTime>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ContentIdentity {
    pub hash: u64,
    pub len: u64,
}

impl ContentIdentity {
    pub(crate) fn from_bytes(bytes: &[u8]) -> Self {
        Self {
            hash: scode_workspace::hash_bytes(bytes),
            len: bytes.len() as u64,
        }
    }
}

impl FileIdentity {
    pub(crate) fn from_metadata(m: &Metadata) -> Option<Self> {
        if m.dev.is_none() && m.ino.is_none() && m.created.is_none() {
            return None;
        }
        Some(Self {
            dev: m.dev,
            ino: m.ino,
            created: m.created,
        })
    }

    /// True unless both sides know a field and it differs
    /// (provably a different file). Unknown fields never
    /// veto pairing; see poll.rs for the exact trade-off.
    pub(crate) fn compatible(&self, other: &Self) -> bool {
        fn field_eq<T: PartialEq>(a: Option<T>, b: Option<T>) -> bool {
            match (a, b) {
                (Some(x), Some(y)) => x == y,
                _ => true,
            }
        }
        field_eq(self.dev, other.dev)
            && field_eq(self.ino, other.ino)
            && field_eq(self.created, other.created)
    }
}

pub(crate) fn refresh_readonly_path(state: &mut AppState, path: &Path) {
    if state.docs.values().any(|d| d.path == path && d.read_only) {
        state.readonly_paths.insert(path.to_path_buf());
    } else {
        state.readonly_paths.remove(path);
    }
}

pub(crate) fn external_write_without_reload(
    entry: &mut DocEntry,
    disk_hash: u64,
    mtime: Option<std::time::SystemTime>,
) {
    entry.file_state.disk_rev = entry.file_state.disk_rev.saturating_add(1);
    entry.file_state.disk_hash = disk_hash;
    entry.file_state.disk_mtime = mtime;
    entry.file_state.conflict = true;
    entry.file_state.consented = false;
}

/// Identity currently observable at `path`, if the fs reports any.
pub(crate) fn identity_at(fs: &dyn FileSystem, path: &std::path::Path) -> Option<FileIdentity> {
    fs.metadata(path)
        .ok()
        .and_then(|m| FileIdentity::from_metadata(&m))
}

/// Re-snapshot a doc's file identity at its current path
/// (no-op when the fs reports none or the doc is gone).
pub(crate) fn refresh_file_identity(state: &mut AppState, doc: crate::types::DocHandle) {
    let path = state.docs.get(&doc).map(|e| e.path.clone());
    if let Some(path) = path
        && let Some(id) = identity_at(state.fs.as_ref(), &path)
        && let Some(entry) = state.docs.get_mut(&doc)
    {
        entry.file_identity = Some(id);
    }
}
/// The sink side of a shared document, mutex-wrapped because
/// `DocumentSink::edit` takes `&mut self`.
pub type SharedSink = Arc<std::sync::Mutex<dyn DocumentSink + Send>>;

pub(crate) struct SharedDocument {
    pub(crate) source: Arc<dyn DocumentSource>,
    pub(crate) sink: SharedSink,
    pub(crate) pending: Arc<std::sync::Mutex<VecDeque<EditBatch>>>,
    pub(crate) _subscription: Option<Subscription>,
    pub(crate) last_seen: u64,
    pub(crate) base_snapshot: Option<TextSnapshot>,
}

impl SharedDocument {
    pub(crate) fn new(
        source: Arc<dyn DocumentSource>,
        sink: SharedSink,
        initial: TextSnapshot,
    ) -> Self {
        let pending = Arc::new(std::sync::Mutex::new(VecDeque::new()));
        let pending_callback = Arc::clone(&pending);
        let subscription = source.subscribe(Box::new(move |batch: &EditBatch| {
            let mut guard = pending_callback
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.push_back(batch.clone());
        }));
        Self {
            source,
            sink,
            pending,
            _subscription: Some(subscription),
            last_seen: initial.revision().as_u64(),
            base_snapshot: Some(initial),
        }
    }
}

fn shared_line_start_byte(text: &str, line: u32) -> ScodeResult<u32> {
    if line == 0 {
        return Ok(0);
    }
    let bytes = text.as_bytes();
    let mut current = 0u32;
    let mut i = 0usize;
    while i < bytes.len() {
        let seq_len = match bytes[i] {
            b'\r' => {
                if bytes.get(i + 1) == Some(&b'\n') {
                    2
                } else {
                    1
                }
            }
            b'\n' => 1,
            _ => {
                i += 1;
                continue;
            }
        };
        current += 1;
        i += seq_len;
        if current == line {
            return u32::try_from(i).map_err(|_| {
                ScodeError::new(
                    scode_proto::ErrorCode::Parse,
                    format!("line {line} start overflow"),
                )
            });
        }
    }
    Err(ScodeError::new(
        scode_proto::ErrorCode::Parse,
        format!("line {line} exceeds document line count"),
    ))
}

fn shared_len_lines(text: &str) -> usize {
    let bytes = text.as_bytes();
    let mut lines = 1usize;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\r' => {
                lines += 1;
                i += if bytes.get(i + 1) == Some(&b'\n') {
                    2
                } else {
                    1
                };
            }
            b'\n' => {
                lines += 1;
                i += 1;
            }
            _ => i += 1,
        }
    }
    lines
}

fn shared_line_text(text: &str, line: u32) -> ScodeResult<String> {
    let start = shared_line_start_byte(text, line)? as usize;
    let bytes = text.as_bytes();
    let mut end = bytes.len();
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'\r' | b'\n' => {
                end = i;
                break;
            }
            _ => i += 1,
        }
    }
    Ok(text.get(start..end).unwrap_or_default().to_string())
}

pub(crate) enum DocumentRef {
    Headless(Box<ShadowDoc>),
    Shared(Box<SharedDocument>),
}

impl DocumentRef {
    pub(crate) fn is_shared(&self) -> bool {
        matches!(self, Self::Shared(_))
    }

    pub(crate) fn as_shared(&self) -> Option<&SharedDocument> {
        match self {
            Self::Shared(shared) => Some(shared),
            Self::Headless(_) => None,
        }
    }

    pub(crate) fn as_shared_mut(&mut self) -> Option<&mut SharedDocument> {
        match self {
            Self::Shared(shared) => Some(shared),
            Self::Headless(_) => None,
        }
    }

    pub(crate) fn revision(&self) -> Revision {
        match self {
            Self::Headless(shadow) => shadow.rev,
            Self::Shared(shared) => shared.source.revision(),
        }
    }

    pub(crate) fn is_dirty(&self) -> bool {
        match self {
            Self::Headless(shadow) => shadow.is_dirty(),
            Self::Shared(shared) => shared.source.is_dirty(),
        }
    }

    pub(crate) fn pending(&self) -> bool {
        match self {
            Self::Headless(shadow) => shadow.pending,
            Self::Shared(shared) => shared.last_seen != shared.source.revision().as_u64(),
        }
    }

    pub(crate) fn snapshot(&self) -> TextSnapshot {
        match self {
            Self::Headless(shadow) => <ShadowDoc as DocumentSource>::snapshot(shadow),
            Self::Shared(shared) => shared.source.snapshot(),
        }
    }

    pub(crate) fn text(&self) -> String {
        match self {
            Self::Headless(shadow) => shadow.text(),
            Self::Shared(shared) => shared.source.snapshot().text().to_string(),
        }
    }

    pub(crate) fn len_bytes(&self) -> usize {
        match self {
            Self::Headless(shadow) => shadow.len_bytes(),
            Self::Shared(shared) => shared.source.snapshot().len_utf8(),
        }
    }

    pub(crate) fn len_utf16(&self) -> u32 {
        match self {
            Self::Headless(shadow) => shadow.len_utf16(),
            Self::Shared(shared) => shared.source.snapshot().len_utf16(),
        }
    }

    pub(crate) fn len_lines(&self) -> usize {
        match self {
            Self::Headless(shadow) => shadow.len_lines(),
            Self::Shared(shared) => shared_len_lines(shared.source.snapshot().text()),
        }
    }

    pub(crate) fn line_text(&self, line: u32) -> ScodeResult<String> {
        match self {
            Self::Headless(shadow) => shadow.line_text(line),
            Self::Shared(shared) => shared_line_text(shared.source.snapshot().text(), line),
        }
    }

    pub(crate) fn byte_to_utf16(&self, offset: u32) -> ScodeResult<u32> {
        match self {
            Self::Headless(shadow) => shadow.byte_to_utf16(offset),
            Self::Shared(shared) => shared.source.snapshot().byte_to_utf16(offset),
        }
    }

    pub(crate) fn utf16_to_byte(&self, offset: u32) -> ScodeResult<u32> {
        match self {
            Self::Headless(shadow) => shadow.utf16_to_byte(offset),
            Self::Shared(shared) => shared.source.snapshot().utf16_to_byte(offset),
        }
    }

    pub(crate) fn byte_to_line_col_byte(&self, offset: u32) -> ScodeResult<LineColByte> {
        match self {
            Self::Headless(shadow) => shadow.byte_to_line_col_byte(offset),
            Self::Shared(shared) => shared.source.snapshot().line_col_byte(offset),
        }
    }

    pub(crate) fn byte_to_line_col(&self, offset: u32) -> ScodeResult<LineCol> {
        match self {
            Self::Headless(shadow) => shadow.byte_to_line_col(offset),
            Self::Shared(shared) => {
                let snapshot = shared.source.snapshot();
                let line_col = snapshot.line_col_byte(offset)?;
                let line_start = offset.saturating_sub(line_col.column_byte);
                let column_utf16 =
                    snapshot.byte_to_utf16(offset)? - snapshot.byte_to_utf16(line_start)?;
                Ok(LineCol {
                    line: line_col.line,
                    column_utf16,
                })
            }
        }
    }

    pub(crate) fn line_col_to_byte(&self, pos: LineCol) -> ScodeResult<u32> {
        match self {
            Self::Headless(shadow) => shadow.line_col_to_byte(pos),
            Self::Shared(shared) => {
                let snapshot = shared.source.snapshot();
                let start = shared_line_start_byte(snapshot.text(), pos.line)?;
                let start16 = snapshot.byte_to_utf16(start)?;
                let target16 = start16.checked_add(pos.column_utf16).ok_or_else(|| {
                    ScodeError::new(
                        scode_proto::ErrorCode::Parse,
                        "line_col_to_byte utf16 overflow",
                    )
                })?;
                let byte = snapshot.utf16_to_byte(target16)?;
                if snapshot.line_col_byte(byte)?.line != pos.line {
                    return Err(ScodeError::invalid_range(format!(
                        "column {} exceeds line {} length",
                        pos.column_utf16, pos.line
                    )));
                }
                Ok(byte)
            }
        }
    }

    pub(crate) fn line_col_to_utf16(&self, pos: LineCol) -> ScodeResult<u32> {
        match self {
            Self::Headless(shadow) => shadow.line_col_to_utf16(pos),
            Self::Shared(shared) => {
                let snapshot = shared.source.snapshot();
                let start = shared_line_start_byte(snapshot.text(), pos.line)?;
                let start16 = snapshot.byte_to_utf16(start)?;
                let target16 = start16.checked_add(pos.column_utf16).ok_or_else(|| {
                    ScodeError::new(
                        scode_proto::ErrorCode::Parse,
                        "line_col_to_utf16 utf16 overflow",
                    )
                })?;
                let byte = snapshot.utf16_to_byte(target16)?;
                if snapshot.line_col_byte(byte)?.line != pos.line {
                    return Err(ScodeError::invalid_range(format!(
                        "column {} exceeds line {} length",
                        pos.column_utf16, pos.line
                    )));
                }
                Ok(target16)
            }
        }
    }

    pub(crate) fn utf16_to_line_col(&self, offset: u32) -> ScodeResult<LineCol> {
        match self {
            Self::Headless(shadow) => shadow.utf16_to_line_col(offset),
            Self::Shared(shared) => {
                let snapshot = shared.source.snapshot();
                let byte = snapshot.utf16_to_byte(offset)?;
                let line_col = snapshot.line_col_byte(byte)?;
                let line_start = byte.saturating_sub(line_col.column_byte);
                let column_utf16 = offset - snapshot.byte_to_utf16(line_start)?;
                Ok(LineCol {
                    line: line_col.line,
                    column_utf16,
                })
            }
        }
    }

    pub(crate) fn mark_saved(&mut self, rev: Revision) {
        match self {
            Self::Headless(shadow) => ShadowDoc::mark_saved(shadow, rev),
            Self::Shared(shared) => shared.source.note_saved(rev),
        }
    }

    pub(crate) fn mark_saved_current(&mut self, rev: Revision) -> bool {
        match self {
            Self::Headless(shadow) => {
                ShadowDoc::mark_saved(shadow, rev);
                true
            }
            Self::Shared(shared) => {
                if shared.source.revision() != rev {
                    return false;
                }
                shared.source.note_saved(rev);
                true
            }
        }
    }

    pub(crate) fn observe(&mut self, value: &str) -> ScodeResult<Option<DocDelta>> {
        match self {
            Self::Headless(shadow) => shadow.observe(value),
            Self::Shared(_) => Err(ScodeError::conflict(
                "document is editor-shared; edits arrive as batches",
            )),
        }
    }

    pub(crate) fn resync(
        &mut self,
        doc_id: DocId,
        value: &str,
        origin: scode_proto::ChangeOrigin,
    ) -> ScodeResult<DocDelta> {
        match self {
            Self::Headless(shadow) => Ok(shadow.resync(value, origin)),
            Self::Shared(shared) => {
                let snapshot = shared.source.snapshot();
                if snapshot.text() == value {
                    let rev = snapshot.revision();
                    return Ok(DocDelta::new(
                        doc_id,
                        rev,
                        rev,
                        origin,
                        EditList::new(),
                        snapshot.len_utf16(),
                    ));
                }
                if shared.source.is_dirty() {
                    return Err(ScodeError::conflict(
                        "shared resync refused: document is dirty",
                    ));
                }
                let base = snapshot.revision().as_u64();
                let old_len_utf16 = snapshot.len_utf16();
                let old_len_bytes = u32::try_from(snapshot.len_utf8()).unwrap_or(u32::MAX);
                let batch = EditBatch {
                    document_id: shared.source.id(),
                    base_revision: base,
                    new_revision: base.saturating_add(1),
                    changes: [ByteChange {
                        start_byte: 0,
                        end_byte_exclusive: old_len_bytes,
                        inserted: Box::from(value),
                    }]
                    .into_iter()
                    .collect(),
                };
                let result = {
                    let mut guard = shared
                        .sink
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    guard.edit(batch)
                };
                match result {
                    Ok(()) => {
                        let post = shared.source.snapshot();
                        if post.revision().as_u64() == base.saturating_add(1) {
                            shared.last_seen = post.revision().as_u64();
                            shared.base_snapshot = Some(post.clone());
                        } else {
                            shared.base_snapshot = None;
                        }
                        let edits = if old_len_utf16 == 0 && value.is_empty() {
                            EditList::new()
                        } else {
                            EditList::from(vec![TextEdit {
                                start_utf16: 0,
                                end_utf16: old_len_utf16,
                                new_text: Arc::from(value),
                            }])
                        };
                        Ok(DocDelta::new(
                            doc_id,
                            Revision(base),
                            Revision(base.saturating_add(1)),
                            origin,
                            edits,
                            post.len_utf16(),
                        ))
                    }
                    Err(e) => Err(e),
                }
            }
        }
    }
}

pub(crate) struct DocEntry {
    pub handle: DocHandle,
    pub doc_id: DocId,
    pub project: ProjectHandle,
    pub path: PathBuf,
    pub doc: DocumentRef,
    pub file_state: DocFileState,
    pub encoding: EncodingInfo,
    pub language_name: Option<String>,
    pub syntax: Option<Document>,
    /// Language id of `syntax` (fresh-reopen fallback, W14).
    pub syntax_language_id: Option<scode_syntax::LanguageId>,
    pub syntax_stale: bool,
    pub folds_cache: Option<(Revision, Arc<Vec<ByteRange>>)>,
    pub open_seq: u64,
    pub last_diagnostics: Vec<scode_lsp::features::DiagnosticOut>,
    /// Last diagnostics generation emitted for this doc (W14).
    pub last_diagnostics_generation: u64,
    pub last_code_actions: Vec<scode_lsp::features::CodeActionOut>,
    /// W18-M1: mirror revision the offered code actions were
    /// issued at. `apply_code_action` refuses when the doc has
    /// moved past it; cleared on revoke, re-stamped after a
    /// successful apply of this menu.
    pub last_code_actions_rev: Option<Revision>,
    /// W20-L3: per-index one-shot mask for the current offer;
    /// a successful apply consumes its index (siblings stay
    /// applicable via the rev restamp). Reset on every new
    /// offer, cleared on revoke.
    pub last_code_actions_consumed: Vec<bool>,
    /// W24-M1: doc path when the current offer was issued.
    /// `apply_code_action` refuses an edit-bearing plan
    /// whose Edit URI still names this offered path after
    /// the doc moved (a missed repath route or a
    /// store-after-repath race); cleared with the offer on
    /// revoke and on every re-path (watcher and api).
    pub last_code_actions_path: Option<PathBuf>,
    /// W20-L4: snapshot of the file identity (dev/ino/birth)
    /// last observed for this doc's path (open/save/reload/
    /// repath/external-write). Unpaired-rename pairing
    /// refuses a destination whose identity provably differs.
    /// `None` = never observed / unsupported fs.
    pub file_identity: Option<FileIdentity>,
    /// Binary-guard verdict at open (F-34).
    pub binary: bool,
    /// Persisted per-tab UI state for this document.
    pub tab_state: TabState,
    /// Backup file currently offered for this document
    /// (`BackupOffered`), when any.
    pub backup: Option<PathBuf>,
    /// Backup destinations this document is held away from
    /// (W62-02): recorded on a backup-shaped rename hold and
    /// cleared on source reappearance, reopen/reload, or
    /// explicit conflict resolution. Later events sourced
    /// from or targeting these paths never re-pair the doc.
    pub held_backups: HashSet<PathBuf>,
    pub held_backup_contents: HashSet<ContentIdentity>,
    pub held_backup_source_removal: bool,
    /// Opened read-only; saves refuse `E_PERMISSION`.
    pub read_only: bool,
    pub large_file_mode: LargeFileMode,
    pub large_file_features: bool,
    pub force_writable: bool,
    pub size_read_only: bool,
    pub deleted_batch: Option<u64>,
}

impl DocEntry {
    pub(crate) fn is_read_only(&self) -> bool {
        self.read_only || self.size_read_only
    }

    pub(crate) fn resync_text(&self, normalized: &str, dominant_eol: Eol) -> String {
        if !self.doc.is_shared() {
            return normalized.to_string();
        }
        match dominant_eol {
            Eol::Crlf => normalized.replace('\n', "\r\n"),
            Eol::Cr => normalized.replace('\n', "\r"),
            Eol::Lf | Eol::Mixed => normalized.to_string(),
        }
    }

    /// Clears the stored code-action offer (W24-M1): used
    /// on trust revocation and on every re-path (watcher
    /// `repath_doc` and api `rename_file`), mirroring the
    /// revoke clear so no stale menu survives a rename.
    pub(crate) fn clear_code_actions(&mut self) {
        self.last_code_actions.clear();
        self.last_code_actions_rev = None;
        self.last_code_actions_consumed.clear();
        self.last_code_actions_path = None;
    }

    pub(crate) fn clear_held_backups(&mut self) {
        self.held_backups.clear();
        self.held_backup_contents.clear();
        self.held_backup_source_removal = false;
    }
}

pub(crate) struct ProjectExt {
    pub window_layout: Option<String>,
    pub tabs: Vec<(PathBuf, TabState)>,
}

pub(crate) struct ProjectState {
    pub handle: ProjectHandle,
    pub root: PathBuf,
    pub trusted: bool,
    /// Shared so searches can clone the `Arc` and drop the
    /// app lock before scanning (W15 M7). Installed by the
    /// background installer thread after `open_project`
    /// returns (W15 M6); `None` until then.
    pub index: Option<Arc<dyn FileIndex>>,
    pub engine: EngineId,
    pub watcher: Option<Watcher>,
    pub index_watch: Option<WatchHandle>,
    pub client: Option<Arc<Client>>,
    pub recipes: Recipes,
    pub settings_layers: SettingsLayers,
    pub settings_effective: EffectiveSettings,
    pub lsp_consents: Vec<LspConsentInfo>,
    pub needs_restart: bool,
    pub index_partial_emitted: bool,
    pub index_complete_emitted: bool,
    pub index_is_placeholder: bool,
    pub last_status: Option<Vec<ServerStatus>>,
    /// Watcher events not yet processed (W15 L9: `poll_events`
    /// bounds work per call and defers the remainder here
    /// instead of holding the lock through a whole batch).
    pub pending_fs_events: std::collections::VecDeque<scode_workspace::FsEvent>,
    pub pending_fs_batch: Option<u64>,
    pub session_last_write: Option<std::time::Instant>,
    pub session_dirty: bool,
    pub window_layout: Option<String>,
    /// Synthetic project for `open_document_read_only`
    /// documents outside every root: no index, no client
    /// attach, no session-restore identity of its own.
    pub detached: bool,
    pub detached_file: Option<PathBuf>,
}

pub(crate) enum SearchStreamMsg {
    Rows(Vec<scode_search::FileMatch>),
    Done,
}

pub(crate) struct SearchStream {
    pub project: ProjectHandle,
    pub token: scode_search::CancelToken,
    pub rx: Receiver<SearchStreamMsg>,
}

impl AppState {
    /// Live trust for an open project, straight from the trust
    /// store (longest-prefix decision wins). The cached
    /// `ProjectState::trusted` flag can go stale when a parent
    /// grant is revoked above a nested project (W16-H1) or when
    /// a revocation lands during client attach, so every
    /// client-use site must consult this, never the cache.
    pub(crate) fn project_live_trusted(&self, handle: ProjectHandle) -> bool {
        self.projects
            .get(&handle)
            .is_some_and(|p| self.trust.is_trusted(&p.root))
    }

    /// The project's LSP client, but only while the project is
    /// live-trusted. `None` for unknown or revoked projects.
    pub(crate) fn live_client(&self, handle: ProjectHandle) -> Option<Arc<Client>> {
        let proj = self.projects.get(&handle)?;
        if !self.trust.is_trusted(&proj.root) {
            return None;
        }
        proj.client.clone()
    }
}

pub(crate) struct AppState {
    pub fs: Arc<dyn FileSystem>,
    pub paths: StoragePaths,
    pub trust: TrustStore,
    pub registry: Arc<Registry>,
    pub projects: HashMap<ProjectHandle, ProjectState>,
    pub docs: HashMap<DocHandle, DocEntry>,
    pub events: VecDeque<AppEvent>,
    pub next_project: u64,
    pub next_doc_handle: u64,
    pub next_doc_id: u32,
    pub next_request: u64,
    pub next_open_seq: u64,
    pub fs_batch_seq: u64,
    pub request_timeout: std::time::Duration,
    pub recents: Vec<RecentProject>,
    pub ext_projects: HashMap<PathBuf, ProjectExt>,
    pub settings_layers: SettingsLayers,
    pub settings_effective: EffectiveSettings,
    pub settings: Arc<Settings>,
    pub active_project: Option<ProjectHandle>,
    pub base_recipes: Recipes,
    pub discovered_recipes: Recipes,
    pub recipe_status: Vec<RecipeFileStatus>,
    pub searches: HashMap<SearchHandle, SearchStream>,
    pub next_search: u64,
    pub readonly_paths: HashSet<PathBuf>,
    pub index_fast_path: bool,
}
