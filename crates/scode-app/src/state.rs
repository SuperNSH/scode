//! Internal single-writer state: one `parking_lot::Mutex<AppState>`;
//! the tokio runtime is owned by `App` for LSP only. The app never
//! owns document text beyond the `scode-doc` mirror: the Editor
//! owns the buffer and undo (030 section 4, 040 section 9).

use crate::types::{
    AppEvent, DocHandle, ProjectHandle, RecentProject, SearchHandle, Settings, TabState,
};
use scode_doc::ShadowDoc;
use scode_index::{EngineId, FileIndex, WatchHandle};
use scode_lsp::client::Client;
use scode_lsp::router::Recipes;
use scode_lsp::server::ServerStatus;
use scode_proto::{ByteRange, DocId, Revision};
use scode_syntax::{Document, Registry};
use scode_workspace::{
    Decoded, DocFileState, Encoding, Eol, FileSystem, Metadata, SettingsStore, StoragePaths,
    TrustStore, Watcher,
};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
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
pub(crate) struct DocEntry {
    pub handle: DocHandle,
    pub doc_id: DocId,
    pub project: ProjectHandle,
    pub path: PathBuf,
    pub shadow: ShadowDoc,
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
    /// Opened read-only; saves refuse `E_PERMISSION`.
    pub read_only: bool,
}

impl DocEntry {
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
    pub index_partial_emitted: bool,
    pub index_complete_emitted: bool,
    pub last_status: Option<Vec<ServerStatus>>,
    /// Watcher events not yet processed (W15 L9: `poll_events`
    /// bounds work per call and defers the remainder here
    /// instead of holding the lock through a whole batch).
    pub pending_fs_events: std::collections::VecDeque<scode_workspace::FsEvent>,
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
    pub request_timeout: std::time::Duration,
    pub recents: Vec<RecentProject>,
    pub ext_projects: HashMap<PathBuf, ProjectExt>,
    pub settings_store: SettingsStore,
    pub settings: Arc<Settings>,
    pub searches: HashMap<SearchHandle, SearchStream>,
    pub next_search: u64,
    pub readonly_paths: HashSet<PathBuf>,
}
