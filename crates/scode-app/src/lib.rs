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

pub mod classify;
mod features;
mod gaps;
mod intel;
mod listdir;
mod poll;
mod project;
mod search;
mod shared;
mod state;
#[doc(hidden)]
pub mod testing;
mod types;

pub use classify::{
    ArchiveFormat, CLASSIFY_MAX_READ, ClassifiedResource, ImageFormat, MAX_STANDARD_RASTER_BYTES,
    MAX_STANDARD_RASTER_PIXELS, OversizeReason, ResourceKind, classify_bytes, classify_open,
    classify_path,
};
pub use listdir::ListStream;
pub use scode_lsp::features::CompletionOut;
pub use scode_workspace::{
    EffectiveSettings, SettingOrigin, SettingsLayers, SettingsReport, SettingsSources,
};
pub use search::{
    StructuralOpenEdits, StructuralRewriteReport, StructuralSearchOutcome, WorkspaceSearchOutcome,
};
pub use state::SharedSink;
pub use types::{
    AppEvent, ApplyCodeAction, CloseReport, Completed, CompletedResult, ConflictResolution,
    DirEntry, DirMeta, DirtyPolicy, DocHandle, DocumentInfo, EditOrigin, FindCase, FindMatch,
    FindQuery, HighlightRange, LargeFileMode, ListOpts, LspConsentInfo, MoveCandidate, OpenOpts,
    PendingRequest, PrepareRename, ProjectHandle, RecentProject, RecipeFileStatus, RecipeInfo,
    RenameOpts, RenameOutcome, RenameReport, ReplaceScope, SaveAllReport, SaveReport, SearchHandle,
    SettingDiff, Settings, SettingsPatch, ShutdownReport, TabState, TrustDecision, TrustState,
};

use scode_lsp::client::{Client, ClientConfig, WorkspaceTrust};
use scode_lsp::router::Recipes;
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use scode_workspace::trust::canonical_ish;
use scode_workspace::{FileSystem, LocalFs, StoragePaths, TrustStore};
use state::{AppState, DocEntry, ProjectExt};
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
    /// Extra roots readable from LSP server responses (dependency
    /// roots, SDKs), on top of each workspace root.
    pub allowed_outside_roots: Vec<PathBuf>,
    /// Allow a warm index to serve explorer directory pages.
    pub index_fast_path: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            storage_root: None,
            recipes: None,
            fs: None,
            request_timeout: Duration::from_secs(10),
            allowed_outside_roots: Vec::new(),
            index_fast_path: true,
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
    /// Adds explicit outside roots readable from LSP responses.
    #[must_use]
    pub fn with_allowed_outside_roots(mut self, roots: Vec<PathBuf>) -> Self {
        self.allowed_outside_roots = roots;
        self
    }
    /// Enables or disables the warm-index directory fast path.
    #[must_use]
    pub fn with_index_fast_path(mut self, enabled: bool) -> Self {
        self.index_fast_path = enabled;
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
    allowed_outside_roots: Vec<PathBuf>,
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
        let (recents, ext_projects) = load_ext_store(fs.as_ref(), &ext_store_path_for(&paths));
        let base_recipes = config.recipes.clone().unwrap_or_else(Recipes::builtins);
        let (discovered_recipes, recipe_status) =
            intel::discover_user_recipes(fs.as_ref(), &paths.lsp_dir());
        let (settings_layers, settings_effective, settings) =
            intel::load_app_settings(fs.as_ref(), &paths);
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
            recents,
            ext_projects,
            settings_layers,
            settings_effective,
            settings,
            active_project: None,
            base_recipes,
            discovered_recipes,
            recipe_status,
            searches: std::collections::HashMap::new(),
            next_search: 1,
            readonly_paths: std::collections::HashSet::new(),
            index_fast_path: config.index_fast_path,
        };
        let app = Self {
            state: Arc::new(parking_lot::Mutex::new(state)),
            runtime: Some(runtime),
            hub: Arc::new(CompletedHub::new()),
            allowed_outside_roots: config.allowed_outside_roots,
        };
        intel::spawn_config_watcher(&app);
        Ok(app)
    }

    /// Builds an LSP client for a trusted project root.
    pub(crate) fn make_client(&self, root: &Path, recipes: &Recipes) -> ScodeResult<Arc<Client>> {
        let mut cfg = ClientConfig::new(root.to_path_buf());
        cfg.recipes = recipes.clone();
        cfg.request_timeout = self.state.lock().request_timeout;
        cfg.allowed_outside_roots = self.allowed_outside_roots.clone();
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

pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn ext_store_path_for(paths: &StoragePaths) -> PathBuf {
    paths.root().join("app-ext-v1.json")
}

#[derive(serde::Serialize, serde::Deserialize)]
struct ExtFile {
    version: u32,
    recents: Vec<ExtRecent>,
    projects: Vec<ExtProject>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct ExtRecent {
    root: PathBuf,
    last_opened_ms: Option<u64>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct ExtProject {
    root: PathBuf,
    window_layout: Option<String>,
    tabs: Vec<ExtTab>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct ExtTab {
    path: PathBuf,
    cursor: Option<scode_proto::LineCol>,
    anchor: Option<scode_proto::LineCol>,
    scroll_top: Option<f32>,
    language_override: Option<String>,
    preview: bool,
}

fn load_ext_store(
    fs: &dyn FileSystem,
    path: &Path,
) -> (
    Vec<RecentProject>,
    std::collections::HashMap<PathBuf, ProjectExt>,
) {
    let Ok(bytes) = fs.read(path, 4 * 1024 * 1024) else {
        return (Vec::new(), std::collections::HashMap::new());
    };
    let Ok(text) = std::str::from_utf8(bytes.as_slice()) else {
        return (Vec::new(), std::collections::HashMap::new());
    };
    let Ok(file) = serde_json::from_str::<ExtFile>(text) else {
        return (Vec::new(), std::collections::HashMap::new());
    };
    let recents = file
        .recents
        .into_iter()
        .take(20)
        .map(|r| RecentProject {
            root: r.root,
            last_opened_ms: r.last_opened_ms,
        })
        .collect();
    let mut projects = std::collections::HashMap::new();
    for project in file.projects {
        let tabs = project
            .tabs
            .into_iter()
            .map(|t| {
                (
                    t.path,
                    TabState {
                        cursor: t.cursor,
                        anchor: t.anchor,
                        scroll_top: t.scroll_top,
                        language_override: t.language_override,
                        preview: t.preview,
                    },
                )
            })
            .collect();
        projects.insert(
            project.root,
            ProjectExt {
                window_layout: project.window_layout,
                tabs,
            },
        );
    }
    (recents, projects)
}

pub(crate) fn write_ext_store_locked(state: &AppState) {
    let mut roots: Vec<PathBuf> = state.ext_projects.keys().cloned().collect();
    roots.sort();
    let file = ExtFile {
        version: 1,
        recents: state
            .recents
            .iter()
            .map(|r| ExtRecent {
                root: r.root.clone(),
                last_opened_ms: r.last_opened_ms,
            })
            .collect(),
        projects: roots
            .iter()
            .filter_map(|root| {
                state.ext_projects.get(root).map(|ext| ExtProject {
                    root: root.clone(),
                    window_layout: ext.window_layout.clone(),
                    tabs: ext
                        .tabs
                        .iter()
                        .map(|(path, tab)| ExtTab {
                            path: path.clone(),
                            cursor: tab.cursor,
                            anchor: tab.anchor,
                            scroll_top: tab.scroll_top,
                            language_override: tab.language_override.clone(),
                            preview: tab.preview,
                        })
                        .collect(),
                })
            })
            .collect(),
    };
    let Ok(json) = serde_json::to_string(&file) else {
        return;
    };
    let path = ext_store_path_for(&state.paths);
    let _ = state.fs.write_atomic(
        &path,
        json.as_bytes(),
        scode_workspace::WriteOptions::default(),
    );
}

pub(crate) fn record_recent_locked(state: &mut AppState, root: &Path) {
    let root = root.to_path_buf();
    state.recents.retain(|r| r.root != root);
    state.recents.insert(
        0,
        RecentProject {
            root,
            last_opened_ms: Some(now_ms()),
        },
    );
    state.recents.truncate(20);
    write_ext_store_locked(state);
}

fn refresh_ext_locked(state: &mut AppState, project: ProjectHandle) {
    let Some(proj) = state.projects.get(&project) else {
        return;
    };
    let root = proj.root.clone();
    let window_layout = proj.window_layout.clone();
    let mut docs: Vec<&DocEntry> = state
        .docs
        .values()
        .filter(|d| d.project == project && !d.is_detached())
        .collect();
    docs.sort_by_key(|d| d.open_seq);
    let tabs = docs
        .iter()
        .map(|d| (d.path.clone(), d.tab_state.clone()))
        .collect();
    state.ext_projects.insert(
        root,
        ProjectExt {
            window_layout,
            tabs,
        },
    );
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
        .filter(|d| d.project == project && !d.is_detached())
        .collect();
    docs.sort_by_key(|d| d.open_seq);
    let tabs: Vec<scode_workspace::TabState> = docs
        .iter()
        .map(|d| {
            let mut tab = scode_workspace::TabState::new(d.path.clone());
            if let Some(cursor) = d.tab_state.cursor {
                tab.cursor_line = cursor.line;
                tab.cursor_col = d
                    .doc
                    .line_col_to_byte(cursor)
                    .ok()
                    .and_then(|byte| d.doc.byte_to_line_col_byte(byte).ok())
                    .map(|lc| lc.column_byte)
                    .unwrap_or(cursor.column_utf16);
            }
            if let Some(scroll) = d.tab_state.scroll_top {
                tab.scroll_line = scroll.max(0.0) as u32;
            }
            tab.language_override = d.tab_state.language_override.clone();
            tab.preview = d.tab_state.preview;
            tab
        })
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
    refresh_ext_locked(state, project);
    write_ext_store_locked(state);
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
    if entry.is_detached()
        || entry.large_file_mode == crate::types::LargeFileMode::ReadOnly
        || (entry.large_file_mode == crate::types::LargeFileMode::Large
            && !entry.large_file_features)
    {
        return;
    }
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
            let text = entry.doc.text();
            let _ = client.close_document(entry.doc_id);
            let _ = client.open_document(entry.doc_id, &uri, lang, &text);
            let realign = scode_proto::DocDelta::new(
                entry.doc_id,
                scode_proto::Revision::ZERO,
                delta.to,
                scode_proto::ChangeOrigin::Resync,
                scode_proto::EditList::new(),
                entry.doc.len_utf16(),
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
