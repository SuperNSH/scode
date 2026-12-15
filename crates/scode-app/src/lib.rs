#![forbid(unsafe_code)]
#![deny(missing_docs)]

//! `scode-app`: the headless application core the UI binds to.
//!
//! Every operation a UI needs, composed from the eight cores
//! (`scode-proto`, `-doc`, `-syntax`, `-languages`, `-workspace`,
//! `-index`, `-lsp`, `-search`), typed, sync-friendly and
//! end-to-end tested headlessly. The nshm bridge
//! (`ext/scode-native`, out of scope) should be a thin typed
//! wrapper over this crate with no logic.
//!
//! Architecture (PRD 030 sections 2/4/6, skills
//! rust-fast-architecture / rust-shared-work):
//! - One tokio multithread runtime (2 workers) owned by `App`,
//!   used only for LSP. Everything else is synchronous behind a
//!   single-writer `parking_lot::Mutex<AppState>`.
//! - Async results (completion, hover, ...) run as tokio tasks
//!   tagged `(DocHandle, Revision)`; `poll_events` drops stale
//!   results (`AppEvent::StaleDropped`) and delivers the rest as
//!   `AppEvent::Completed`.
//! - Editor ownership invariant: the app never owns document
//!   text. The UI/Editor pushes `document_edited(doc, value)`;
//!   programmatic edits (`apply_edits`) go through
//!   `ShadowDoc::apply_local` and are returned as `Vec<TextEdit>`
//!   (UTF-16) for the Editor; the next echo reconciles. Undo is
//!   the Editor's (`undo_boundary` is a documented no-op marker).
//! - Trust: untrusted projects get no LSP spawn and no
//!   auto-save outside the workspace (`scode-workspace` trust
//!   capabilities + `scode-lsp` `WorkspaceTrust`).
//! - Syntax documents resync incrementally (W14 task 3, PRD 050
//!   section 4): every edit path feeds record-only
//!   `Document::edited` calls derived from the delta, and the
//!   next highlight/fold/bracket query reparses once against
//!   the edited tree (fresh reopen on error trees/desync).

mod features;
mod poll;
mod project;
mod search;
mod state;
mod types;

pub use search::{StructuralSearchOutcome, WorkspaceSearchOutcome};
pub use types::{
    AppEvent, ApplyCodeAction, CloseReport, Completed, CompletedResult, ConflictResolution,
    DirtyPolicy, DocHandle, DocumentInfo, EditOrigin, FindCase, FindMatch, FindQuery,
    HighlightRange, PendingRequest, ProjectHandle, RenameReport, ReplaceScope, SaveAllReport,
    SaveReport, TrustDecision,
};

use scode_lsp::client::{Client, ClientConfig, WorkspaceTrust};
use scode_lsp::router::Recipes;
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use scode_workspace::trust::canonical_ish;
use scode_workspace::{FileSystem, LocalFs, StoragePaths, TrustStore};
use state::{AppState, DocEntry};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use types::CompletedHub;

/// Application configuration.
#[derive(Clone)]
pub struct AppConfig {
    /// Storage root override (tests); default is the platform
    /// data root (`scode_workspace::StoragePaths::from_env`).
    pub storage_root: Option<PathBuf>,
    /// LSP recipes; `None` = builtins (rust-analyzer etc.).
    pub recipes: Option<Recipes>,
    /// File-service override (fault injection in tests);
    /// `None` = `LocalFs` with trash under the storage root.
    pub fs: Option<Arc<dyn FileSystem>>,
    /// Per-request LSP timeout used by feature tasks.
    pub request_timeout: Duration,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            storage_root: None,
            recipes: None,
            fs: None,
            request_timeout: Duration::from_secs(10),
        }
    }
}

impl AppConfig {
    /// Config with an explicit storage root (tests).
    #[must_use]
    pub fn with_storage_root(root: impl Into<PathBuf>) -> Self {
        Self {
            storage_root: Some(root.into()),
            ..Self::default()
        }
    }
    /// Overrides the LSP recipe set (e.g. the mock server).
    #[must_use]
    pub fn with_recipes(mut self, recipes: Recipes) -> Self {
        self.recipes = Some(recipes);
        self
    }
    /// Overrides the file service (fault injection).
    #[must_use]
    pub fn with_fs(mut self, fs: Arc<dyn FileSystem>) -> Self {
        self.fs = Some(fs);
        self
    }
}

/// The headless application core. All methods take `&self`;
/// state is interior behind the single-writer mutex.
pub struct App {
    pub(crate) state: Arc<parking_lot::Mutex<AppState>>,
    /// `Option` so `Drop` can take the runtime and shut it
    /// down explicitly (`shutdown_timeout`) instead of letting
    /// the field drop implicitly after `Drop::drop` (W15 L11:
    /// implicit runtime teardown from TLS/thread exit raced
    /// parked worker threads and printed tokio panics).
    pub(crate) runtime: Option<tokio::runtime::Runtime>,
    pub(crate) hub: Arc<CompletedHub>,
    recipes: Option<Recipes>,
}

impl App {
    /// The owned tokio runtime. Only `None` while `Drop` runs
    /// (which holds `&mut self`, so no concurrent call is
    /// possible); the unreachable arm keeps the no-panic rule
    /// for every live `&self` call site.
    pub(crate) fn runtime(&self) -> &tokio::runtime::Runtime {
        // Invariant (see field docs): `None` only inside
        // `Drop`, which holds `&mut self`, so no `&self` call
        // site can observe it. Same internal-invariant style
        // as the `expect`s in poll.rs.
        self.runtime.as_ref().expect("App runtime taken by Drop")
    }
}

impl App {
    /// Creates an app: storage dirs, trust store (fail-closed on
    /// a corrupt file), builtin language packs, and the owned
    /// 2-worker tokio runtime for LSP.
    pub fn new(config: AppConfig) -> ScodeResult<Self> {
        let paths = match &config.storage_root {
            Some(root) => StoragePaths::with_root(root.clone()),
            None => StoragePaths::from_env(),
        };
        let fs: Arc<dyn FileSystem> = match config.fs.clone() {
            Some(fs) => fs,
            None => Arc::new(LocalFs::with_trash_root(paths.trash_dir())),
        };
        let _ = fs.create_dir_all(paths.root());
        let _ = fs.create_dir_all(&paths.sessions_dir());
        let trust = match TrustStore::load(fs.as_ref(), &paths.trust_file()) {
            Ok(store) => store,
            // Fail closed: a corrupt trust file means untrusted,
            // never a silent grant (090 section 11).
            Err(_) => TrustStore::new(),
        };
        let mut registry = scode_syntax::Registry::new();
        scode_languages::register_all(&mut registry)?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|e| ScodeError::new(ErrorCode::Internal, format!("tokio runtime: {e}")))?;
        let state = AppState {
            fs,
            paths,
            trust,
            registry: Arc::new(registry),
            projects: std::collections::HashMap::new(),
            docs: std::collections::HashMap::new(),
            events: VecDeque::new(),
            next_project: 1,
            next_doc_handle: 1,
            next_doc_id: 1,
            next_request: 1,
            next_open_seq: 1,
            request_timeout: config.request_timeout,
        };
        Ok(Self {
            state: Arc::new(parking_lot::Mutex::new(state)),
            runtime: Some(runtime),
            hub: Arc::new(CompletedHub::new()),
            recipes: config.recipes,
        })
    }

    /// Builds an LSP client for a trusted project root.
    pub(crate) fn make_client(&self, root: &Path, recipes: &Recipes) -> ScodeResult<Arc<Client>> {
        let mut cfg = ClientConfig::new(root.to_path_buf());
        cfg.recipes = recipes.clone();
        cfg.request_timeout = self.state.lock().request_timeout;
        let client = Client::start(
            cfg,
            WorkspaceTrust::Trusted,
            self.runtime().handle().clone(),
        )?;
        Ok(Arc::new(client))
    }

    /// Shuts a client down synchronously (bounded), for
    /// clients that were built but must not be attached
    /// (trust revoked during attach, W16-H1) and for revoked
    /// projects whose clients were taken under the lock.
    pub(crate) fn shutdown_client_blocking(&self, client: &Client) {
        let runtime = self.runtime();
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            runtime.block_on(async move {
                let _ = tokio::time::timeout(Duration::from_secs(2), client.shutdown()).await;
            });
        }));
    }

    pub(crate) fn default_recipes(&self) -> Recipes {
        match &self.recipes {
            Some(r) => r.clone(),
            None => Recipes::builtins(),
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        // Best-effort graceful LSP shutdown so dropping an app
        // (session tests) does not leak server processes.
        let clients: Vec<Arc<Client>> = {
            let mut st = self.state.lock();
            flush_all_sessions_locked(&mut st);
            st.projects
                .values_mut()
                .filter_map(|p| p.client.take())
                .collect()
        };
        // W15 L11: take the runtime and shut it down explicitly
        // (bounded) instead of an implicit field drop racing
        // parked workers at thread/TLS teardown.
        let Some(runtime) = self.runtime.take() else {
            return;
        };
        if !clients.is_empty() {
            let runtime_ref = &runtime;
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                runtime_ref.block_on(async move {
                    for c in &clients {
                        let _ = tokio::time::timeout(Duration::from_secs(2), c.shutdown()).await;
                    }
                });
            }));
        }
        runtime.shutdown_timeout(Duration::from_secs(2));
    }
}

/// `scode_workspace::trust::canonical_ish` under a short alias.
pub(crate) fn canon(path: &Path) -> PathBuf {
    canonical_ish(path)
}

/// Resolves `path` against `root` (relative paths join the root),
/// canonicalises best-effort, and requires containment in `root`.
pub(crate) fn resolve_inside(root: &Path, path: &Path) -> ScodeResult<PathBuf> {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    };
    let resolved = canon(&joined);
    let root_c = canon(root);
    if !resolved.starts_with(&root_c) {
        return Err(ScodeError::new(
            ErrorCode::Permission,
            format!(
                "path {} is outside workspace {}",
                joined.display(),
                root.display()
            ),
        ));
    }
    Ok(resolved)
}

pub(crate) const SESSION_WRITE_INTERVAL: Duration = Duration::from_millis(500);

pub(crate) fn persist_session_locked(state: &mut AppState, project: ProjectHandle) {
    let now = std::time::Instant::now();
    let due = match state.projects.get(&project) {
        Some(proj) => match proj.session_last_write {
            None => true,
            Some(last) => now.duration_since(last) >= SESSION_WRITE_INTERVAL,
        },
        None => return,
    };
    if !due {
        if let Some(proj) = state.projects.get_mut(&project) {
            proj.session_dirty = true;
        }
        return;
    }
    write_session_locked(state, project);
}

pub(crate) fn flush_session_locked(state: &mut AppState, project: ProjectHandle) {
    let should_write = state
        .projects
        .get(&project)
        .is_some_and(|p| p.session_dirty || p.session_last_write.is_none());
    if should_write {
        write_session_locked(state, project);
    }
}

pub(crate) fn flush_all_sessions_locked(state: &mut AppState) {
    let handles: Vec<ProjectHandle> = state.projects.keys().copied().collect();
    for handle in handles {
        flush_session_locked(state, handle);
    }
}

/// Writes the session for one project from its open tabs.
/// Best-effort (errors are swallowed: a lost session must never
/// fail an edit; the next open reports `recovered` honestly).
pub(crate) fn write_session_locked(state: &mut AppState, project: ProjectHandle) {
    let Some(proj) = state.projects.get(&project) else {
        return;
    };
    let root = proj.root.clone();
    let mut docs: Vec<&DocEntry> = state
        .docs
        .values()
        .filter(|d| d.project == project)
        .collect();
    docs.sort_by_key(|d| d.open_seq);
    let tabs: Vec<scode_workspace::TabState> = docs
        .iter()
        .map(|d| scode_workspace::TabState::new(d.path.clone()))
        .collect();
    let active = tabs.len().checked_sub(1);
    let recents: Vec<PathBuf> = tabs.iter().rev().map(|t| t.path.clone()).collect();
    let session = scode_workspace::Session {
        window: scode_workspace::WindowState {
            open_tabs: tabs,
            active_tab: active,
            recent_files: recents,
            ..scode_workspace::WindowState::default()
        },
        workspace_path: Some(root.clone()),
        ..scode_workspace::Session::default()
    };
    let path = state.paths.session_file(&root);
    let _ = session.save(state.fs.as_ref(), &path);
    if let Some(proj) = state.projects.get_mut(&project) {
        proj.session_last_write = Some(std::time::Instant::now());
        proj.session_dirty = false;
    }
}

/// Forwards a shadow delta to the project's LSP client (when the
/// document is LSP-open). On a revision-gap conflict the client
/// document is closed/reopened at the current text and realigned
/// with a synthetic empty delta (see module docs).
pub(crate) fn lsp_forward_delta(state: &AppState, entry: &DocEntry, delta: &scode_proto::DocDelta) {
    // W16-H1: never forward to a client whose project is no
    // longer live-trusted, even if a handle somehow survives.
    let Some(client) = state.live_client(entry.project) else {
        return;
    };
    let Some(lang) = &entry.language_name else {
        return;
    };
    match client.did_change(delta) {
        Ok(()) => {}
        Err(e) if e.code == ErrorCode::Conflict => {
            let uri = scode_lsp::features::path_to_file_uri(&entry.path);
            let text = entry.shadow.text();
            let _ = client.close_document(entry.doc_id);
            let _ = client.open_document(entry.doc_id, &uri, lang, &text);
            let realign = scode_proto::DocDelta::new(
                entry.doc_id,
                scode_proto::Revision::ZERO,
                delta.to,
                scode_proto::ChangeOrigin::Resync,
                scode_proto::EditList::new(),
                entry.shadow.len_utf16(),
            );
            let _ = client.did_change(&realign);
        }
        Err(_) => {}
    }
}

/// Mock-server entry for `#[cfg(test)]` unit tests in this crate
/// that spawn this test binary as a mock LSP (the recipe filter
/// is the exact test name `mock_server_entry`, mirroring
/// `crates/scode-app/tests/app.rs`). Returns immediately when
/// `SCODE_MOCK_LSP` is absent (the normal `cargo test` path).
#[cfg(test)]
#[test]
fn mock_server_entry() {
    scode_lsp::mock_server::maybe_run_mock_server();
}
