#![forbid(unsafe_code)]

//! Client facade (060 sections 3/6): start(config, trust, runtime),
//! untrusted workspaces spawn nothing, typed feature calls with
//! cancellation and newest-wins coalescing, document lifecycle,
//! debounced diagnostics access, and typed status. One tokio
//! runtime (2 workers by caller construction) serves all servers;
//! no work runs on a caller/UI thread beyond enqueue.

use crate::features::{
    ApplyPlan, CodeActionOut, CompletionItemOut, DiagnosticOut, FileOps, HoverOut,
    IncomingTextEdit, LocationOut, PathPolicy, convert_completion, convert_hover,
    convert_workspace_edit, plan_workspace_edit,
};
use crate::positions::{PositionEncoding, line_col_range_to_lsp, line_col_to_lsp};
use crate::router::{CoalesceKey, Pending, RecipeStatus, Recipes, RequestHandle, Router};
use crate::server::{
    HookSlot, ServerHooks, ServerState, ServerStatus, ServerSupervisor, SupervisorConfig,
};
use crate::sync::{DidOpenOut, DocumentSync, SyncConfig};
use parking_lot::Mutex;
use scode_doc::DocCoords;
use scode_proto::{
    DocDelta, DocId, ErrorCode, LineCol, LineColRange, RequestId, Revision, ScodeError, ScodeResult,
};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Status text for untrusted workspaces (060 section 10).
pub const RESTRICTED_MODE_STATUS: &str = "LSP disabled (restricted mode)";

/// Workspace trust gate for spawning servers.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceTrust {
    /// User trusted this workspace; servers may spawn.
    Trusted,
    /// Restricted mode: zero spawns.
    Untrusted,
}

/// Per-feature request timeout overrides (None = client default).
#[derive(Clone, Copy, Debug, Default)]
pub struct FeatureTimeouts {
    /// Completion timeout.
    pub completion: Option<Duration>,
    /// Hover timeout.
    pub hover: Option<Duration>,
    /// Definition timeout.
    pub definition: Option<Duration>,
    /// References timeout.
    pub references: Option<Duration>,
    /// Rename timeout.
    pub rename: Option<Duration>,
    /// Formatting timeout.
    pub formatting: Option<Duration>,
    /// Code action timeout.
    pub code_action: Option<Duration>,
}

/// Client configuration.
#[derive(Clone, Debug)]
pub struct ClientConfig {
    /// Workspace root (cwd for servers, containment root).
    pub workspace_root: PathBuf,
    /// Recipe set.
    pub recipes: Recipes,
    /// Server ids disabled by settings.
    pub disabled_servers: Vec<Box<str>>,
    /// Env keys stripped from every child.
    pub secret_env_keys: Vec<Box<str>>,
    /// Extra roots readable from server responses (definitions
    /// into dependencies), on top of the workspace root.
    pub allowed_outside_roots: Vec<PathBuf>,
    /// Document sync tunables.
    pub sync_config: SyncConfig,
    /// Supervisor tunables (timeouts, backoff base).
    pub supervisor_config: SupervisorConfig,
    /// Default request timeout.
    pub request_timeout: Duration,
    /// Per-feature timeout overrides.
    pub feature_timeouts: FeatureTimeouts,
}

impl ClientConfig {
    /// Creates a config for a workspace root with built-in
    /// recipes and 060 default timeouts.
    #[must_use]
    pub fn new(workspace_root: PathBuf) -> Self {
        Self {
            workspace_root,
            recipes: Recipes::builtins(),
            disabled_servers: Vec::new(),
            secret_env_keys: Vec::new(),
            allowed_outside_roots: Vec::new(),
            sync_config: SyncConfig::default(),
            supervisor_config: SupervisorConfig::default(),
            request_timeout: Duration::from_secs(10),
            feature_timeouts: FeatureTimeouts::default(),
        }
    }
}

struct ClientInner {
    config: ClientConfig,
    router: Arc<Router>,
    sync: Arc<DocumentSync>,
    supervisors: Mutex<HashMap<Box<str>, Arc<ServerSupervisor>>>,
    diagnostics: Arc<crate::server::DiagnosticsStore>,
    doc_languages: Mutex<HashMap<DocId, Box<str>>>,
    uri_map: Arc<Mutex<HashMap<String, DocId>>>,
    live_handles: Mutex<HashMap<RequestId, RequestHandle>>,
    doc_handles: Mutex<HashMap<DocId, Vec<RequestHandle>>>,
    policy: PathPolicy,
}

impl ClientInner {
    fn supervisor(&self, server_id: &str) -> Option<Arc<ServerSupervisor>> {
        self.supervisors.lock().get(server_id).cloned()
    }

    fn server_for_language(&self, language_id: &str) -> Option<Box<str>> {
        self.router.servers_for(language_id).into_iter().find(|id| {
            self.supervisor(id)
                .map_or(false, |s| s.status().state == ServerState::Ready)
        })
    }

    fn any_server_for_language(&self, language_id: &str) -> Option<Box<str>> {
        self.router.servers_for(language_id).into_iter().next()
    }

    fn language_of(&self, doc: DocId) -> ScodeResult<Box<str>> {
        self.doc_languages.lock().get(&doc).cloned().ok_or_else(|| {
            ScodeError::new(ErrorCode::NotFound, format!("document {doc} is not open"))
        })
    }

    fn coords_for_uri(&self, uri: &str) -> Option<Arc<DocCoords>> {
        let doc = self.uri_map.lock().get(uri).copied()?;
        self.sync.coords(doc)
    }

    fn position_for(
        &self,
        doc: DocId,
        pos: LineCol,
        enc: PositionEncoding,
    ) -> ScodeResult<serde_json::Value> {
        let coords = self.sync.coords(doc).ok_or_else(|| {
            ScodeError::new(ErrorCode::NotFound, format!("document {doc} is not open"))
        })?;
        let p = line_col_to_lsp(pos, &coords, enc)?;
        Ok(match serde_json::to_value(p) {
            Ok(v) => v,
            Err(_) => serde_json::Value::Null,
        })
    }

    fn range_for(
        &self,
        doc: DocId,
        range: LineColRange,
        enc: PositionEncoding,
    ) -> ScodeResult<serde_json::Value> {
        let coords = self.sync.coords(doc).ok_or_else(|| {
            ScodeError::new(ErrorCode::NotFound, format!("document {doc} is not open"))
        })?;
        let r = line_col_range_to_lsp(range, &coords, enc)?;
        Ok(match serde_json::to_value(r) {
            Ok(v) => v,
            Err(_) => serde_json::Value::Null,
        })
    }
}

impl ServerHooks for ClientInner {
    fn on_ready(&self, server_id: &str) {
        let Some(sup) = self.supervisor(server_id) else {
            return;
        };
        let caps = sup.capabilities();
        self.sync
            .set_server_params_all(caps.encoding, caps.sync_kind);
        for doc in self.sync.open_docs() {
            self.sync.register_save(
                doc,
                caps.will_save,
                caps.did_save,
                caps.did_save_include_text,
            );
            let lang = match self.doc_languages.lock().get(&doc).cloned() {
                Some(l) => l,
                None => continue,
            };
            let first = self.router.servers_for(&lang).into_iter().next();
            if first.as_deref() != Some(server_id) {
                continue;
            }
            let Some(opened) = self.sync.reopen_params(doc) else {
                continue;
            };
            if !opened.enabled {
                continue;
            }
            let _ = self.send_open_params(server_id, &opened);
        }
    }

    fn on_disconnect(&self, _server_id: &str) {
        // Diagnostics cleared and versions preserved by the
        // supervisor/sync layers; watchdog restarts.
    }
}

impl ClientInner {
    fn send_open_params(&self, server_id: &str, opened: &DidOpenOut) -> ScodeResult<()> {
        let Some(sup) = self.supervisor(server_id) else {
            return Err(ScodeError::new(ErrorCode::Lsp, "server not running"));
        };
        let Some(conn) = sup.connection() else {
            return Err(ScodeError::new(ErrorCode::Lsp, "server not connected"));
        };
        conn.send_notification(
            "textDocument/didOpen",
            serde_json::json!({
                "textDocument": {
                    "uri": opened.uri.as_ref(),
                    "languageId": opened.language_id.as_ref(),
                    "version": opened.version,
                    "text": opened.text.as_ref()
                }
            }),
        )
    }

    fn send_notification_for_doc(
        &self,
        doc: DocId,
        method: &str,
        params: serde_json::Value,
    ) -> ScodeResult<bool> {
        let lang = match self.doc_languages.lock().get(&doc).cloned() {
            Some(l) => l,
            None => return Ok(false),
        };
        let Some(server_id) = self
            .server_for_language(&lang)
            .or_else(|| self.any_server_for_language(&lang))
        else {
            return Ok(false);
        };
        let Some(sup) = self.supervisor(&server_id) else {
            return Ok(false);
        };
        let Some(conn) = sup.connection() else {
            return Ok(false);
        };
        if sup.status().state != ServerState::Ready {
            return Ok(false);
        }
        conn.send_notification(method, params)?;
        Ok(true)
    }
}

/// LSP client. Construct with Client::start; feature calls are
/// async (or pending+finish for explicit cancellation).
pub struct Client {
    inner: Arc<ClientInner>,
}

fn timeout_choice(choice: Option<Duration>, fallback: Duration) -> Duration {
    match choice {
        Some(d) => d,
        None => fallback,
    }
}

struct Issued<T> {
    pending: Pending<T>,
    timeout: Duration,
    server_id: Box<str>,
}

impl Client {
    /// Starts the client. Untrusted workspaces return
    /// E_PERMISSION and spawn nothing (status text:
    /// RESTRICTED_MODE_STATUS). Servers spawn asynchronously on
    /// the supplied runtime (ONE multithread runtime, 2 workers
    /// by caller construction); poll status() for Ready.
    pub fn start(
        config: ClientConfig,
        trust: WorkspaceTrust,
        runtime: tokio::runtime::Handle,
    ) -> ScodeResult<Self> {
        if trust == WorkspaceTrust::Untrusted {
            return Err(ScodeError::new(
                ErrorCode::Permission,
                RESTRICTED_MODE_STATUS,
            ));
        }
        let mut sup_config = config.supervisor_config.clone();
        if sup_config.secret_env_keys.is_empty() && !config.secret_env_keys.is_empty() {
            sup_config.secret_env_keys = config.secret_env_keys.clone();
        }
        let policy = PathPolicy::new(
            vec![config.workspace_root.clone()],
            config.allowed_outside_roots.clone(),
        );
        let router = Arc::new(Router::new(
            config.recipes.clone(),
            config.disabled_servers.clone(),
        ));
        let sync = Arc::new(DocumentSync::new(config.sync_config.clone()));
        let diagnostics = Arc::new(crate::server::DiagnosticsStore::new());
        let uri_map = Arc::new(Mutex::new(HashMap::new()));
        let coords_sync = Arc::clone(&sync);
        let coords_uri_map = Arc::clone(&uri_map);
        let coords_hook: crate::server::CoordsHook = Arc::new(move |uri: &str| {
            let doc = coords_uri_map.lock().get(uri).copied()?;
            coords_sync.coords(doc)
        });
        let inner = Arc::new(ClientInner {
            config: ClientConfig {
                supervisor_config: sup_config.clone(),
                ..config.clone()
            },
            router: Arc::clone(&router),
            sync: Arc::clone(&sync),
            supervisors: Mutex::new(HashMap::new()),
            diagnostics: Arc::clone(&diagnostics),
            doc_languages: Mutex::new(HashMap::new()),
            uri_map,
            live_handles: Mutex::new(HashMap::new()),
            doc_handles: Mutex::new(HashMap::new()),
            policy,
        });
        // Build supervisors for installed recipes.
        for recipe in config.recipes.all() {
            if recipe.disabled || config.disabled_servers.iter().any(|d| d == &recipe.id) {
                continue;
            }
            let status = config
                .recipes
                .status_of(&recipe.id, &config.disabled_servers);
            match status {
                Some(RecipeStatus::Installed(_)) => {}
                _ => continue,
            }
            let slot = Arc::new(HookSlot::new());
            slot.set(inner.clone());
            let sup = Arc::new(ServerSupervisor::new(
                &recipe.id,
                recipe.clone(),
                config.workspace_root.clone(),
                sup_config.clone(),
                Arc::clone(&diagnostics),
                slot,
                Arc::clone(&coords_hook),
            ));
            sup.attach_self(Arc::clone(&sup));
            inner
                .supervisors
                .lock()
                .insert(recipe.id.clone(), Arc::clone(&sup));
            {
                let _guard = runtime.enter();
                let _watchdog = sup.spawn_watchdog();
            }
            runtime.spawn(async move {
                let _ = sup.start().await;
            });
        }
        Ok(Self { inner })
    }

    /// Status text for a restricted (untrusted) client that was
    /// never started.
    #[must_use]
    pub fn restricted_status() -> ServerStatus {
        ServerStatus {
            server_id: Box::from(""),
            state: ServerState::Stopped,
            detail: RESTRICTED_MODE_STATUS.into(),
            queue_len: 0,
            failures: 0,
        }
    }

    /// Typed status for every configured server (installed or
    /// not). Missing binaries report Stopped + install hint.
    #[must_use]
    pub fn status(&self) -> Vec<ServerStatus> {
        let mut out = Vec::new();
        for recipe in self.inner.config.recipes.all() {
            if let Some(sup) = self.inner.supervisor(&recipe.id) {
                out.push(sup.status());
            } else if recipe.disabled
                || self
                    .inner
                    .config
                    .disabled_servers
                    .iter()
                    .any(|d| d == &recipe.id)
            {
                out.push(ServerStatus {
                    server_id: recipe.id.clone(),
                    state: ServerState::Stopped,
                    detail: "disabled".into(),
                    queue_len: 0,
                    failures: 0,
                });
            } else {
                let hint = recipe
                    .install
                    .get("linux")
                    .or_else(|| recipe.install.values().next())
                    .map_or("not installed", |h| h.as_ref());
                out.push(ServerStatus {
                    server_id: recipe.id.clone(),
                    state: ServerState::Stopped,
                    detail: format!("not installed; install: {hint}").into_boxed_str(),
                    queue_len: 0,
                    failures: 0,
                });
            }
        }
        out
    }

    /// Graceful shutdown of all servers (2 s grace, then kill).
    pub async fn shutdown(&self) -> ScodeResult<()> {
        let supervisors: Vec<Arc<ServerSupervisor>> =
            self.inner.supervisors.lock().values().cloned().collect();
        for sup in supervisors {
            let _ = sup.shutdown().await;
        }
        Ok(())
    }

    /// Manual restart of one server (clears Failed/fatal states).
    pub async fn restart_server(&self, server_id: &str) -> ScodeResult<()> {
        let sup = self.inner.supervisor(server_id).ok_or_else(|| {
            ScodeError::new(ErrorCode::NotFound, format!("unknown server {server_id}"))
        })?;
        sup.start().await
    }

    /// Opens a document and notifies its server when Ready
    /// (otherwise on_ready sends it). Large-file gate applies.
    pub fn open_document(
        &self,
        doc: DocId,
        uri: &str,
        language_id: &str,
        text: &str,
    ) -> ScodeResult<DidOpenOut> {
        let opened = self.inner.sync.did_open(doc, uri, language_id, text)?;
        self.inner
            .doc_languages
            .lock()
            .insert(doc, language_id.into());
        self.inner.uri_map.lock().insert(uri.to_string(), doc);
        if opened.enabled
            && let Some(server_id) = self.inner.server_for_language(language_id)
        {
            if let Some(sup) = self.inner.supervisor(&server_id) {
                let caps = sup.capabilities();
                self.inner
                    .sync
                    .set_server_params(doc, caps.encoding, caps.sync_kind);
                self.inner.sync.register_save(
                    doc,
                    caps.will_save,
                    caps.did_save,
                    caps.did_save_include_text,
                );
            }
            let _ = self.inner.send_open_params(&server_id, &opened);
        }
        Ok(opened)
    }

    /// Applies a delta to the mirror and sends any due didChange
    /// (debounce window). Call flush_documents(true) on save.
    pub fn did_change(&self, delta: &DocDelta) -> ScodeResult<()> {
        self.inner.sync.did_change(delta)?;
        let _ = self.flush_documents(false);
        Ok(())
    }

    /// Flushes pending didChange notifications (respecting the
    /// debounce/full-interval unless force). Returns count sent.
    pub fn flush_documents(&self, force: bool) -> ScodeResult<usize> {
        let pending = self.inner.sync.flush_due(Instant::now(), force)?;
        let mut sent = 0usize;
        for change in pending {
            let Some(doc) = self.inner.uri_map.lock().get(change.uri.as_ref()).copied() else {
                continue;
            };
            let lang = self.inner.doc_languages.lock().get(&doc).cloned();
            let Some(lang) = lang else { continue };
            let Some(server_id) = self
                .inner
                .server_for_language(&lang)
                .or_else(|| self.inner.any_server_for_language(&lang))
            else {
                continue;
            };
            let Some(sup) = self.inner.supervisor(&server_id) else {
                continue;
            };
            let Some(conn) = sup.connection() else {
                continue;
            };
            if sup.status().state != ServerState::Ready {
                continue;
            }
            let changes: Vec<serde_json::Value> = change
                .changes
                .iter()
                .map(|c| {
                    let mut obj = serde_json::json!({ "text": c.text.as_ref() });
                    if let Some(range) = &c.range
                        && let Some(map) = obj.as_object_mut()
                    {
                        map.insert(
                            "range".to_string(),
                            match serde_json::to_value(range) {
                                Ok(v) => v,
                                Err(_) => serde_json::Value::Null,
                            },
                        );
                    }
                    obj
                })
                .collect();
            conn.send_notification(
                "textDocument/didChange",
                serde_json::json!({
                    "textDocument": { "uri": change.uri.as_ref(), "version": change.version },
                    "contentChanges": changes
                }),
            )?;
            sent += 1;
        }
        Ok(sent)
    }

    /// Closes a document: drops pending sync changes, cancels its
    /// in-flight requests, clears its diagnostics.
    pub fn close_document(&self, doc: DocId) -> ScodeResult<()> {
        let lang_before = self.inner.doc_languages.lock().get(&doc).cloned();
        let closed = self.inner.sync.did_close(doc)?;
        // Send didClose while routing info is still available.
        if let Some(lang) = &lang_before
            && let Some(server_id) = self
                .inner
                .server_for_language(lang)
                .or_else(|| self.inner.any_server_for_language(lang))
            && let Some(sup) = self.inner.supervisor(&server_id)
            && let Some(conn) = sup.connection()
        {
            let _ = conn.send_notification(
                "textDocument/didClose",
                serde_json::json!({ "textDocument": { "uri": closed.uri.as_ref() } }),
            );
        }
        self.inner.doc_languages.lock().remove(&doc);
        self.inner.uri_map.lock().remove(closed.uri.as_ref());
        self.inner.diagnostics.clear_uri(&closed.uri);
        let handles = match self.inner.doc_handles.lock().remove(&doc) {
            Some(v) => v,
            None => Vec::new(),
        };
        for h in &handles {
            h.cancel();
        }
        Ok(())
    }

    /// Flushes (force) then sends willSave/didSave when the
    /// server registered them.
    pub fn save_document(&self, doc: DocId) -> ScodeResult<()> {
        let _ = self.flush_documents(true);
        if let Some(uri) = self.inner.sync.will_save(doc) {
            let _ = self.inner.send_notification_for_doc(
                doc,
                "textDocument/willSave",
                serde_json::json!({ "textDocument": { "uri": uri.as_ref() }, "reason": 1 }),
            );
        }
        if let Some(saved) = self.inner.sync.did_save(doc) {
            let mut params = serde_json::json!({ "textDocument": { "uri": saved.uri.as_ref() } });
            if let Some(text) = &saved.text
                && let Some(map) = params.as_object_mut()
            {
                map.insert("text".to_string(), serde_json::json!(text.as_ref()));
            }
            let _ = self
                .inner
                .send_notification_for_doc(doc, "textDocument/didSave", params);
        }
        Ok(())
    }

    /// Current mirror revision for an open document.
    #[must_use]
    pub fn document_revision(&self, doc: DocId) -> Option<Revision> {
        self.inner.sync.client_revision(doc)
    }

    /// Current mirrored text for an open document.
    #[must_use]
    pub fn document_text(&self, doc: DocId) -> Option<String> {
        self.inner.sync.text_snapshot(doc)
    }

    /// Current diagnostics for a URI (latest per server, merged).
    #[must_use]
    pub fn diagnostics(&self, uri: &str) -> Vec<DiagnosticOut> {
        self.inner.diagnostics.snapshot(uri)
    }

    /// Whether any publishDiagnostics (even empty) arrived for a uri.
    #[must_use]
    pub fn has_diagnostics(&self, uri: &str) -> bool {
        self.inner.diagnostics.has_entry(uri)
    }

    /// Diagnostics waited out over the 150 ms debounce: resolves
    /// once no new publish arrived for 150 ms (bounded wait).
    pub async fn diagnostics_debounced(&self, uri: &str) -> Vec<DiagnosticOut> {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let snap = self.inner.diagnostics.snapshot(uri);
            match self.inner.diagnostics.last_update(uri) {
                Some(last) if Instant::now().duration_since(last) >= Duration::from_millis(150) => {
                    return snap;
                }
                Some(_) => {}
                None => return snap,
            }
            if Instant::now() >= deadline {
                return snap;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Outstanding request queue length for one server (bounded
    /// at SupervisorConfig::queue_capacity, default 512).
    #[must_use]
    pub fn queue_len(&self, server_id: &str) -> usize {
        self.inner
            .supervisor(server_id)
            .map_or(0, |s| s.connection().map_or(0, |c| c.queue_len()))
    }

    /// Cancels a live request by id. Returns true when found.
    #[must_use]
    pub fn cancel(&self, id: RequestId) -> bool {
        match self.inner.live_handles.lock().get(&id).cloned() {
            Some(h) => {
                h.cancel();
                true
            }
            None => false,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn issue<T, F>(
        &self,
        doc: Option<DocId>,
        language_id: &str,
        method: &str,
        params: serde_json::Value,
        coalesce_key: Option<CoalesceKey>,
        timeout: Duration,
        convert: F,
    ) -> ScodeResult<Issued<T>>
    where
        F: Fn(serde_json::Value) -> ScodeResult<T> + Send + Sync + 'static,
    {
        let server_id = self
            .inner
            .router
            .servers_for(language_id)
            .into_iter()
            .find(|id| {
                self.inner
                    .supervisor(id)
                    .map_or(false, |s| s.status().state == ServerState::Ready)
            })
            .ok_or_else(|| {
                // Distinguish unknown language from not-ready.
                if self.inner.router.servers_for(language_id).is_empty() {
                    ScodeError::new(
                        ErrorCode::Unsupported,
                        format!("no language server for language `{language_id}`"),
                    )
                } else {
                    ScodeError::new(
                        ErrorCode::Lsp,
                        format!("server for `{language_id}` is not ready"),
                    )
                    .with_retryable(true)
                }
            })?;
        if self.inner.router.is_degraded(&server_id, Instant::now()) {
            return Err(ScodeError::new(
                ErrorCode::Lsp,
                format!("server {server_id} degraded (circuit breaker open)"),
            )
            .with_retryable(true));
        }
        let sup = self
            .inner
            .supervisor(&server_id)
            .ok_or_else(|| ScodeError::new(ErrorCode::Lsp, "server disappeared"))?;
        let conn = sup.connection().ok_or_else(|| {
            ScodeError::new(ErrorCode::Lsp, "server not connected").with_retryable(true)
        })?;
        let (wire_id, rx) = conn.send_request(method, params)?;
        let request_id = self.inner.router.next_request_id();
        let handle = RequestHandle::new(request_id, wire_id, &server_id);
        {
            let conn2 = Arc::clone(&conn);
            handle.set_cancel_hook(Arc::new(move || {
                conn2.cancel_wire(wire_id);
            }));
        }
        let responded_at = match doc {
            Some(d) => match self.inner.sync.client_revision(d) {
                Some(r) => r,
                None => Revision::ZERO,
            },
            None => Revision::ZERO,
        };
        let sync_ref = Arc::clone(&self.inner.sync);
        let current_rev: Arc<dyn Fn() -> Revision + Send + Sync> = match doc {
            Some(d) => Arc::new(move || match sync_ref.client_revision(d) {
                Some(r) => r,
                None => Revision::ZERO,
            }),
            None => Arc::new(|| Revision::ZERO),
        };
        let sync_ref2 = Arc::clone(&self.inner.sync);
        let doc_closed: Arc<dyn Fn() -> bool + Send + Sync> = match doc {
            Some(d) => Arc::new(move || !sync_ref2.is_open(d)),
            None => Arc::new(|| false),
        };
        let mut pending = Pending::new(
            handle.clone(),
            rx,
            responded_at,
            current_rev,
            doc_closed,
            Arc::new(convert),
        );
        self.inner
            .live_handles
            .lock()
            .insert(request_id, handle.clone());
        if let Some(d) = doc {
            self.inner
                .doc_handles
                .lock()
                .entry(d)
                .or_default()
                .push(handle.clone());
        }
        if let Some(key) = coalesce_key {
            let router = Arc::clone(&self.inner.router);
            let key_clone = key.clone();
            let id = handle.id();
            pending.set_on_forget(Arc::new(move || {
                router.forget_coalesce(&key_clone, id);
            }));
            if let Some(old) = self.inner.router.register_coalesce(key, handle.clone()) {
                old.cancel();
            }
        }
        Ok(Issued {
            pending,
            timeout,
            server_id,
        })
    }

    async fn finish<T>(
        issued: Issued<T>,
        _router: Arc<Router>,
        server_id_for_breaker: Box<str>,
    ) -> ScodeResult<T> {
        let handle = issued.pending.handle().clone();
        let timeout = issued.timeout;
        match tokio::time::timeout(timeout, issued.pending.finish()).await {
            Ok(r) => r,
            Err(_) => {
                let _ = server_id_for_breaker;
                handle.cancel();
                Err(ScodeError::new(
                    ErrorCode::LspTimeout,
                    format!("request timed out after {timeout:?}"),
                )
                .with_source(handle.server_id().to_string()))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn call<T, F>(
        &self,
        doc: Option<DocId>,
        language_id: &str,
        method: &str,
        params: serde_json::Value,
        coalesce_key: Option<CoalesceKey>,
        timeout: Duration,
        convert: F,
    ) -> ScodeResult<T>
    where
        F: Fn(serde_json::Value) -> ScodeResult<T> + Send + Sync + 'static,
    {
        let issued = self.issue(
            doc,
            language_id,
            method,
            params,
            coalesce_key,
            timeout,
            convert,
        )?;
        let server_id = issued.server_id.clone();
        let router = Arc::clone(&self.inner.router);
        let handle_server = server_id.clone();
        let result = Self::finish(issued, router.clone(), handle_server).await;
        if matches!(&result, Err(e) if e.code == ErrorCode::LspTimeout) {
            router.record_timeout(&server_id, Instant::now());
        }
        result
    }

    fn uri_and_lang(&self, doc: DocId) -> ScodeResult<(String, Box<str>)> {
        let uri = self.inner.sync.uri_of(doc).ok_or_else(|| {
            ScodeError::new(ErrorCode::NotFound, format!("document {doc} is not open"))
        })?;
        let lang = self.inner.language_of(doc)?;
        Ok((uri, lang))
    }

    fn encoding_for(&self, server_id: &str) -> PositionEncoding {
        self.inner
            .supervisor(server_id)
            .map_or(PositionEncoding::Utf16, |s| s.capabilities().encoding)
    }

    fn server_id_for(&self, language_id: &str) -> ScodeResult<Box<str>> {
        self.inner
            .router
            .servers_for(language_id)
            .into_iter()
            .find(|id| {
                self.inner
                    .supervisor(id)
                    .map_or(false, |s| s.status().state == ServerState::Ready)
            })
            .ok_or_else(|| {
                ScodeError::new(
                    ErrorCode::Lsp,
                    format!("server for `{language_id}` is not ready"),
                )
                .with_retryable(true)
            })
    }

    /// Starts a completion request (pending form: cancel() on
    /// the handle sends $/cancelRequest).
    pub fn completion_pending(
        &self,
        doc: DocId,
        pos: LineCol,
    ) -> ScodeResult<Pending<Vec<CompletionItemOut>>> {
        let (uri, lang) = self.uri_and_lang(doc)?;
        let server_id = self.server_id_for(&lang)?;
        let enc = self.encoding_for(&server_id);
        let position = self.inner.position_for(doc, pos, enc)?;
        let key: CoalesceKey = ("completion".into(), uri.clone().into_boxed_str(), pos);
        let issued = self.issue(
            Some(doc),
            &lang,
            "textDocument/completion",
            serde_json::json!({
                "textDocument": { "uri": uri },
                "position": position,
                "context": { "triggerKind": 1 }
            }),
            Some(key),
            timeout_choice(
                self.inner.config.feature_timeouts.completion,
                self.inner.config.request_timeout,
            ),
            |v| {
                if v.is_null() {
                    return Ok(Vec::new());
                }
                let resp: lsp_types::CompletionResponse =
                    serde_json::from_value(v).map_err(|e| {
                        ScodeError::new(ErrorCode::Parse, format!("completion response: {e}"))
                    })?;
                Ok(convert_completion(&resp))
            },
        )?;
        Ok(issued.pending)
    }

    /// Completion convenience wrapper (pending + finish).
    pub async fn completion(
        &self,
        doc: DocId,
        pos: LineCol,
    ) -> ScodeResult<Vec<CompletionItemOut>> {
        let (uri, _lang) = self.uri_and_lang(doc)?;
        let pending = self.completion_pending(doc, pos)?;
        let _ = uri;
        let server_id = pending.handle().server_id().to_string();
        let timeout = timeout_choice(
            self.inner.config.feature_timeouts.completion,
            self.inner.config.request_timeout,
        );
        let issued = Issued {
            pending,
            timeout,
            server_id: server_id.into_boxed_str(),
        };
        let router = Arc::clone(&self.inner.router);
        let breaker_server = issued.server_id.clone();
        let result = Self::finish(issued, router.clone(), breaker_server.clone()).await;
        if matches!(&result, Err(e) if e.code == ErrorCode::LspTimeout) {
            router.record_timeout(&breaker_server, Instant::now());
        }
        result
    }

    /// Hover (pending form).
    pub fn hover_pending(
        &self,
        doc: DocId,
        pos: LineCol,
    ) -> ScodeResult<Pending<Option<HoverOut>>> {
        let (uri, lang) = self.uri_and_lang(doc)?;
        let server_id = self.server_id_for(&lang)?;
        let enc = self.encoding_for(&server_id);
        let position = self.inner.position_for(doc, pos, enc)?;
        let coords = self.inner.sync.coords(doc);
        let key: CoalesceKey = ("hover".into(), uri.clone().into_boxed_str(), pos);
        let issued = self.issue(
            Some(doc),
            &lang,
            "textDocument/hover",
            serde_json::json!({ "textDocument": { "uri": uri }, "position": position }),
            Some(key),
            timeout_choice(
                self.inner.config.feature_timeouts.hover,
                self.inner.config.request_timeout,
            ),
            move |v| {
                if v.is_null() {
                    return Ok(None);
                }
                let hover: lsp_types::Hover = serde_json::from_value(v).map_err(|e| {
                    ScodeError::new(ErrorCode::Parse, format!("hover response: {e}"))
                })?;
                Ok(Some(convert_hover(&hover, coords.as_deref(), enc)))
            },
        )?;
        Ok(issued.pending)
    }

    /// Hover convenience wrapper.
    pub async fn hover(&self, doc: DocId, pos: LineCol) -> ScodeResult<Option<HoverOut>> {
        let pending = self.hover_pending(doc, pos)?;
        let timeout = timeout_choice(
            self.inner.config.feature_timeouts.hover,
            self.inner.config.request_timeout,
        );
        let server_id = pending.handle().server_id().to_string().into_boxed_str();
        let issued = Issued {
            pending,
            timeout,
            server_id: server_id.clone(),
        };
        let router = Arc::clone(&self.inner.router);
        let result = Self::finish(issued, router.clone(), server_id.clone()).await;
        if matches!(&result, Err(e) if e.code == ErrorCode::LspTimeout) {
            router.record_timeout(&server_id, Instant::now());
        }
        result
    }

    /// Definition (pending form; path-validated on finish).
    pub fn definition_pending(
        &self,
        doc: DocId,
        pos: LineCol,
    ) -> ScodeResult<Pending<Vec<LocationOut>>> {
        let (uri, lang) = self.uri_and_lang(doc)?;
        let server_id = self.server_id_for(&lang)?;
        let enc = self.encoding_for(&server_id);
        let position = self.inner.position_for(doc, pos, enc)?;
        let inner = Arc::clone(&self.inner);
        let issued = self.issue(
            Some(doc),
            &lang,
            "textDocument/definition",
            serde_json::json!({ "textDocument": { "uri": uri }, "position": position }),
            None,
            timeout_choice(
                self.inner.config.feature_timeouts.definition,
                self.inner.config.request_timeout,
            ),
            move |v| inner_locations(&inner, v, true),
        )?;
        Ok(issued.pending)
    }

    /// Definition convenience wrapper.
    pub async fn definition(&self, doc: DocId, pos: LineCol) -> ScodeResult<Vec<LocationOut>> {
        let pending = self.definition_pending(doc, pos)?;
        let timeout = timeout_choice(
            self.inner.config.feature_timeouts.definition,
            self.inner.config.request_timeout,
        );
        let server_id = pending.handle().server_id().to_string().into_boxed_str();
        let issued = Issued {
            pending,
            timeout,
            server_id: server_id.clone(),
        };
        let router = Arc::clone(&self.inner.router);
        let result = Self::finish(issued, router.clone(), server_id.clone()).await;
        if matches!(&result, Err(e) if e.code == ErrorCode::LspTimeout) {
            router.record_timeout(&server_id, Instant::now());
        }
        result
    }

    /// References (pending form).
    pub fn references_pending(
        &self,
        doc: DocId,
        pos: LineCol,
    ) -> ScodeResult<Pending<Vec<LocationOut>>> {
        let (uri, lang) = self.uri_and_lang(doc)?;
        let server_id = self.server_id_for(&lang)?;
        let enc = self.encoding_for(&server_id);
        let position = self.inner.position_for(doc, pos, enc)?;
        let inner = Arc::clone(&self.inner);
        let issued = self.issue(
            Some(doc),
            &lang,
            "textDocument/references",
            serde_json::json!({
                "textDocument": { "uri": uri },
                "position": position,
                "context": { "includeDeclaration": true }
            }),
            None,
            timeout_choice(
                self.inner.config.feature_timeouts.references,
                self.inner.config.request_timeout,
            ),
            move |v| inner_locations(&inner, v, false),
        )?;
        Ok(issued.pending)
    }

    /// References convenience wrapper.
    pub async fn references(&self, doc: DocId, pos: LineCol) -> ScodeResult<Vec<LocationOut>> {
        let pending = self.references_pending(doc, pos)?;
        let timeout = timeout_choice(
            self.inner.config.feature_timeouts.references,
            self.inner.config.request_timeout,
        );
        let server_id = pending.handle().server_id().to_string().into_boxed_str();
        let issued = Issued {
            pending,
            timeout,
            server_id: server_id.clone(),
        };
        let router = Arc::clone(&self.inner.router);
        let result = Self::finish(issued, router.clone(), server_id.clone()).await;
        if matches!(&result, Err(e) if e.code == ErrorCode::LspTimeout) {
            router.record_timeout(&server_id, Instant::now());
        }
        result
    }

    /// Formatting (pending form). Empty result = already
    /// formatted (060 section 6).
    pub fn formatting_pending(&self, doc: DocId) -> ScodeResult<Pending<Vec<IncomingTextEdit>>> {
        let (uri, lang) = self.uri_and_lang(doc)?;
        let server_id = self.server_id_for(&lang)?;
        let enc = self.encoding_for(&server_id);
        let coords = self.inner.sync.coords(doc);
        let issued = self.issue(
            Some(doc),
            &lang,
            "textDocument/formatting",
            serde_json::json!({
                "textDocument": { "uri": uri },
                "options": { "tabSize": 4, "insertSpaces": true }
            }),
            None,
            timeout_choice(
                self.inner.config.feature_timeouts.formatting,
                self.inner.config.request_timeout,
            ),
            move |v| {
                if v.is_null() {
                    return Ok(Vec::new());
                }
                let edits: Vec<lsp_types::TextEdit> = serde_json::from_value(v).map_err(|e| {
                    ScodeError::new(ErrorCode::Parse, format!("formatting response: {e}"))
                })?;
                let mut out = Vec::with_capacity(edits.len());
                for e in edits {
                    let range = match &coords {
                        Some(c) => {
                            match crate::positions::lsp_range_to_line_col_range(&e.range, c, enc) {
                                Ok(v) => v,
                                Err(_) => LineColRange::new_unchecked_ordered(
                                    LineCol::new(e.range.start.line, e.range.start.character),
                                    LineCol::new(e.range.end.line, e.range.end.character),
                                ),
                            }
                        }
                        None => LineColRange::new_unchecked_ordered(
                            LineCol::new(e.range.start.line, e.range.start.character),
                            LineCol::new(e.range.end.line, e.range.end.character),
                        ),
                    };
                    out.push(IncomingTextEdit {
                        range,
                        new_text: e.new_text.into_boxed_str(),
                    });
                }
                Ok(out)
            },
        )?;
        Ok(issued.pending)
    }

    /// Formatting convenience wrapper.
    pub async fn formatting(&self, doc: DocId) -> ScodeResult<Vec<IncomingTextEdit>> {
        let pending = self.formatting_pending(doc)?;
        let timeout = timeout_choice(
            self.inner.config.feature_timeouts.formatting,
            self.inner.config.request_timeout,
        );
        let server_id = pending.handle().server_id().to_string().into_boxed_str();
        let issued = Issued {
            pending,
            timeout,
            server_id: server_id.clone(),
        };
        let router = Arc::clone(&self.inner.router);
        let result = Self::finish(issued, router.clone(), server_id.clone()).await;
        if matches!(&result, Err(e) if e.code == ErrorCode::LspTimeout) {
            router.record_timeout(&server_id, Instant::now());
        }
        result
    }

    /// Code actions (pending form).
    pub fn code_action_pending(
        &self,
        doc: DocId,
        range: LineColRange,
        pos: LineCol,
    ) -> ScodeResult<Pending<Vec<CodeActionOut>>> {
        let (uri, lang) = self.uri_and_lang(doc)?;
        let server_id = self.server_id_for(&lang)?;
        let enc = self.encoding_for(&server_id);
        let position = self.inner.position_for(doc, pos, enc)?;
        let lsp_range = self.inner.range_for(doc, range, enc)?;
        let diags = self.inner.diagnostics.snapshot(&uri);
        let intersecting: Vec<serde_json::Value> = diags
            .iter()
            .filter(|d| d.range.start <= range.end && range.start <= d.range.end)
            .map(|d| {
                serde_json::json!({
                    "range": {
                        "start": { "line": d.range.start.line, "character": d.range.start.column_utf16 },
                        "end": { "line": d.range.end.line, "character": d.range.end.column_utf16 }
                    },
                    "severity": d.severity,
                    "message": d.message.as_ref()
                })
            })
            .collect();
        let issued = self.issue(
            Some(doc),
            &lang,
            "textDocument/codeAction",
            serde_json::json!({
                "textDocument": { "uri": uri },
                "range": lsp_range,
                "position": position,
                "context": { "diagnostics": intersecting, "only": ["quickfix", "source"] }
            }),
            None,
            timeout_choice(
                self.inner.config.feature_timeouts.code_action,
                self.inner.config.request_timeout,
            ),
            |v| {
                if v.is_null() {
                    return Ok(Vec::new());
                }
                let actions: Vec<lsp_types::CodeActionOrCommand> = serde_json::from_value(v)
                    .map_err(|e| {
                        ScodeError::new(ErrorCode::Parse, format!("codeAction response: {e}"))
                    })?;
                Ok(actions
                    .into_iter()
                    .map(|a| match a {
                        lsp_types::CodeActionOrCommand::CodeAction(ca) => CodeActionOut {
                            title: ca.title.into_boxed_str(),
                            kind: ca.kind.map(|k| k.as_str().to_string().into_boxed_str()),
                        },
                        lsp_types::CodeActionOrCommand::Command(cmd) => CodeActionOut {
                            title: cmd.title.into_boxed_str(),
                            kind: None,
                        },
                    })
                    .collect())
            },
        )?;
        Ok(issued.pending)
    }

    /// Code action convenience wrapper.
    pub async fn code_action(
        &self,
        doc: DocId,
        range: LineColRange,
        pos: LineCol,
    ) -> ScodeResult<Vec<CodeActionOut>> {
        let pending = self.code_action_pending(doc, range, pos)?;
        let timeout = timeout_choice(
            self.inner.config.feature_timeouts.code_action,
            self.inner.config.request_timeout,
        );
        let server_id = pending.handle().server_id().to_string().into_boxed_str();
        let issued = Issued {
            pending,
            timeout,
            server_id: server_id.clone(),
        };
        let router = Arc::clone(&self.inner.router);
        let result = Self::finish(issued, router.clone(), server_id.clone()).await;
        if matches!(&result, Err(e) if e.code == ErrorCode::LspTimeout) {
            router.record_timeout(&server_id, Instant::now());
        }
        result
    }

    /// Rename: prepareRename then rename, returning a validated
    /// ApplyPlan (execution is the workspace layer's job via
    /// features::execute_plan with a FileOps).
    pub async fn rename(&self, doc: DocId, pos: LineCol, new_name: &str) -> ScodeResult<ApplyPlan> {
        let (uri, lang) = self.uri_and_lang(doc)?;
        let server_id = self.server_id_for(&lang)?;
        let enc = self.encoding_for(&server_id);
        let position = self.inner.position_for(doc, pos, enc)?;
        let coords = self.inner.sync.coords(doc);
        // prepareRename (best-effort validation surface)
        let _prepared: Option<LineColRange> = self
            .call(
                Some(doc),
                &lang,
                "textDocument/prepareRename",
                serde_json::json!({ "textDocument": { "uri": uri.clone() }, "position": position.clone() }),
                None,
                timeout_choice(self.inner
                    .config
                    .feature_timeouts
                    .rename, self.inner.config.request_timeout),
                move |v| {
                    if v.is_null() {
                        return Ok(None);
                    }
                    // Range or {range, placeholder}
                    if let Ok(range) = serde_json::from_value::<lsp_types::Range>(v.clone()) {
                        let converted = match &coords {
                            Some(c) => match crate::positions::lsp_range_to_line_col_range(&range, c, enc) { Ok(v) => v, Err(_) => LineColRange::new_unchecked_ordered(
                                        LineCol::new(range.start.line, range.start.character),
                                        LineCol::new(range.end.line, range.end.character),
                                    ) },
                            None => LineColRange::new_unchecked_ordered(
                                LineCol::new(range.start.line, range.start.character),
                                LineCol::new(range.end.line, range.end.character),
                            ),
                        };
                        return Ok(Some(converted));
                    }
                    Ok(None)
                },
            )
            .await?;
        let inner = Arc::clone(&self.inner);
        let edit: lsp_types::WorkspaceEdit = self
            .call(
                Some(doc),
                &lang,
                "textDocument/rename",
                serde_json::json!({
                    "textDocument": { "uri": uri },
                    "position": position,
                    "newName": new_name
                }),
                None,
                timeout_choice(
                    self.inner.config.feature_timeouts.rename,
                    self.inner.config.request_timeout,
                ),
                |v| {
                    serde_json::from_value(v).map_err(|e| {
                        ScodeError::new(ErrorCode::Parse, format!("rename response: {e}"))
                    })
                },
            )
            .await?;
        let ops = {
            let inner2 = Arc::clone(&inner);
            let resolver = move |u: &str| inner2.coords_for_uri(u);
            convert_workspace_edit(&edit, &resolver, enc)?
        };
        let ops_source = ClientFileOps {
            inner: Arc::clone(&inner),
        };
        plan_workspace_edit(&ops, &ops_source, &inner.policy)
    }

    /// Builds a FileOps adapter over mirrored docs + disk (for
    /// execute_plan on closed files; open-doc writes go through
    /// the editor in the real app and are rejected here).
    #[must_use]
    pub fn file_ops(&self) -> ClientFileOps {
        ClientFileOps {
            inner: Arc::clone(&self.inner),
        }
    }
}

fn inner_locations(
    inner: &ClientInner,
    v: serde_json::Value,
    is_definition: bool,
) -> ScodeResult<Vec<LocationOut>> {
    // Reuse the conversion logic via a throwaway path: duplicate
    // of Client::locations_convert body operating on inner.
    if v.is_null() {
        return Ok(Vec::new());
    }
    let mut raw: Vec<(String, lsp_types::Range)> = Vec::new();
    if is_definition {
        let parsed: Result<lsp_types::GotoDefinitionResponse, _> = serde_json::from_value(v);
        match parsed {
            Ok(lsp_types::GotoDefinitionResponse::Scalar(loc)) => {
                raw.push((loc.uri.as_str().to_string(), loc.range));
            }
            Ok(lsp_types::GotoDefinitionResponse::Array(locs)) => {
                for loc in locs {
                    raw.push((loc.uri.as_str().to_string(), loc.range));
                }
            }
            Ok(lsp_types::GotoDefinitionResponse::Link(links)) => {
                for link in links {
                    raw.push((link.target_uri.as_str().to_string(), link.target_range));
                }
            }
            Err(e) => {
                return Err(ScodeError::new(
                    ErrorCode::Parse,
                    format!("definition response: {e}"),
                ));
            }
        }
    } else {
        let parsed: Result<Vec<lsp_types::Location>, _> = serde_json::from_value(v);
        match parsed {
            Ok(locs) => {
                for loc in locs {
                    raw.push((loc.uri.as_str().to_string(), loc.range));
                }
            }
            Err(e) => {
                return Err(ScodeError::new(
                    ErrorCode::Parse,
                    format!("references response: {e}"),
                ));
            }
        }
    }
    if raw.len() > 10_000 {
        raw.truncate(10_000);
    }
    let mut out = Vec::with_capacity(raw.len());
    for (uri, range) in raw {
        inner.policy.canonical_inside_uri(&uri)?;
        let coords = inner.coords_for_uri(&uri);
        let converted = match &coords {
            Some(c) => {
                match crate::positions::lsp_range_to_line_col_range(
                    &range,
                    c,
                    PositionEncoding::Utf16,
                ) {
                    Ok(v) => v,
                    Err(_) => LineColRange::new_unchecked_ordered(
                        LineCol::new(range.start.line, range.start.character),
                        LineCol::new(range.end.line, range.end.character),
                    ),
                }
            }
            None => LineColRange::new_unchecked_ordered(
                LineCol::new(range.start.line, range.start.character),
                LineCol::new(range.end.line, range.end.character),
            ),
        };
        out.push(LocationOut {
            uri: uri.into_boxed_str(),
            range: converted,
        });
    }
    Ok(out)
}

/// FileOps over mirrored documents + the real filesystem.
pub struct ClientFileOps {
    inner: Arc<ClientInner>,
}

impl FileOps for ClientFileOps {
    fn version_of(&self, uri: &str) -> ScodeResult<Option<i32>> {
        let doc = self.inner.uri_map.lock().get(uri).copied();
        match doc {
            Some(d) => Ok(self.inner.sync.server_version(d)),
            None => Ok(None),
        }
    }

    fn read_text(&self, uri: &str) -> ScodeResult<String> {
        if let Some(doc) = self.inner.uri_map.lock().get(uri).copied()
            && let Some(text) = self.inner.sync.text_snapshot(doc)
        {
            return Ok(text);
        }
        let path = crate::features::uri_to_path(uri)?;
        std::fs::read_to_string(&path).map_err(ScodeError::from)
    }

    fn write_text(&self, uri: &str, text: &str) -> ScodeResult<()> {
        if self.inner.uri_map.lock().contains_key(uri) {
            return Err(ScodeError::new(
                ErrorCode::Permission,
                "open documents are written through the editor, not FileOps",
            ));
        }
        let path = crate::features::uri_to_path(uri)?;
        std::fs::write(&path, text).map_err(ScodeError::from)
    }

    fn create_file(&self, uri: &str) -> ScodeResult<()> {
        let path = crate::features::uri_to_path(uri)?;
        if path.exists() {
            return Err(ScodeError::conflict(format!("file already exists: {uri}")));
        }
        std::fs::write(&path, "").map_err(ScodeError::from)
    }

    fn rename_file(&self, old_uri: &str, new_uri: &str) -> ScodeResult<()> {
        let old = crate::features::uri_to_path(old_uri)?;
        let new = crate::features::uri_to_path(new_uri)?;
        std::fs::rename(&old, &new).map_err(ScodeError::from)
    }

    fn delete_file(&self, uri: &str) -> ScodeResult<()> {
        let path = crate::features::uri_to_path(uri)?;
        std::fs::remove_file(&path).map_err(ScodeError::from)
    }
}
