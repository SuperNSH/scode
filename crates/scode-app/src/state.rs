//! Internal single-writer state: one `parking_lot::Mutex<AppState>`;
//! the tokio runtime is owned by `App` for LSP only. The app never
//! owns document text beyond the `scode-doc` mirror: the Editor
//! owns the buffer and undo (030 section 4, 040 section 9).

use crate::types::{AppEvent, DocHandle, ProjectHandle};
use scode_doc::ShadowDoc;
use scode_index::{EngineId, FileIndex, WatchHandle};
use scode_lsp::client::Client;
use scode_lsp::router::Recipes;
use scode_lsp::server::ServerStatus;
use scode_proto::{DocId, Revision};
use scode_syntax::{Document, Registry};
use scode_workspace::{
    Decoded, DocFileState, Encoding, Eol, FileSystem, StoragePaths, TrustStore, Watcher,
};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;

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
}
