#![forbid(unsafe_code)]

//! Client facade (060 sections 3/6): start(config, trust, runtime),
//! untrusted workspaces spawn nothing, typed feature calls with
//! cancellation and newest-wins coalescing, document lifecycle,
//! debounced diagnostics access, and typed status. One tokio
//! runtime (2 workers by caller construction) serves all servers;
//! no work runs on a caller/UI thread beyond enqueue.

use crate::features::{
    ApplyPlan, CodeActionOut, CommandOut, CompletionOut, DiagnosticOut, FileOps, HoverOut,
    IncomingTextEdit, LocationOut, PathPolicy, PrepareRenameOut, convert_completion, convert_hover,
    convert_workspace_edit, plan_workspace_edit,
};
use crate::positions::{PositionEncoding, line_col_range_to_lsp, line_col_to_lsp};
use crate::router::{CoalesceKey, Pending, RecipeStatus, Recipes, RequestHandle, Router};
use crate::server::{
    HookSlot, ServerHooks, ServerState, ServerStatus, ServerSupervisor, SupervisorConfig,
};
use crate::sync::{DidChangeOut, DidOpenOut, DocumentSync, SyncConfig};
use parking_lot::Mutex;
use scode_doc::DocCoords;
use scode_proto::{
    DocDelta, DocId, ErrorCode, LineCol, LineColRange, RequestId, Revision, ScodeError, ScodeResult,
};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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
    /// Caller runtime (lazy spawn M6, debounce timer L8,
    /// Drop shutdown M7).
    runtime: tokio::runtime::Handle,
    flush_timer_active: AtomicBool,
    /// Bumped by every successful did_change (W13 M1): the
    /// flush timer snapshots it at each attempt so a deadline
    /// exit can tell new work (re-arm) from stale unflushable
    /// pending (stop; did_change/on_ready re-arm later).
    did_change_seq: AtomicU64,
    shutting_down: AtomicBool,
    /// Serializes did_change / flush / didOpen-ensure across
    /// threads (F1): a flush's peek+enqueue+commit and a
    /// did_change's mirror update can never interleave.
    flush_lock: Mutex<()>,
    /// Per-(doc, server) didOpen tracking (F4/F6): server id ->
    /// last sync version that server is known to hold (didOpen
    /// text version or last didChange version enqueued to it).
    /// Absence means the server must receive didOpen before any
    /// feature or didChange.
    opened_on: Mutex<HashMap<DocId, HashMap<Box<str>, i32>>>,
    /// Servers a didOpen is owed to (enqueue failed, e.g.
    /// queue-full, or server not Ready yet); retried on flush
    /// and on_ready (F6). Retained across disconnects.
    open_wanted: Mutex<HashMap<DocId, HashSet<Box<str>>>>,
    /// Lazy-spawn CAS guard (F3): server ids with a start()
    /// already in flight from ensure_started.
    lazy_starting: Mutex<HashSet<Box<str>>>,
    /// Weak self-reference for spawn-cleanup paths that only
    /// hold &ClientInner (set once at construction).
    self_weak: Mutex<Option<std::sync::Weak<ClientInner>>>,
}

impl ClientInner {
    fn supervisor(&self, server_id: &str) -> Option<Arc<ServerSupervisor>> {
        self.supervisors.lock().get(server_id).cloned()
    }

    /// M6 lazy spawn: start a supervisor for one server if it
    /// is Stopped (never started, or cleanly shut down). Failed
    /// supervisors stay Failed until manual restart_server.
    /// F3: a CAS-style in-flight set makes concurrent callers
    /// (burst-opening files at startup) spawn at most one start
    /// task; ServerSupervisor::start_lock is the second belt.
    fn ensure_started(&self, server_id: &str) {
        let Some(sup) = self.supervisor(server_id) else {
            return;
        };
        if sup.status().state == ServerState::Stopped {
            let id_box: Box<str> = server_id.into();
            {
                let mut starting = self.lazy_starting.lock();
                if !starting.insert(id_box.clone()) {
                    return;
                }
            }
            let weak = self.self_weak.lock().clone();
            self.runtime.spawn(async move {
                let _ = sup.start().await;
                if let Some(inner) = weak.as_ref().and_then(|w| w.upgrade()) {
                    inner.lazy_starting.lock().remove(id_box.as_ref());
                }
            });
        }
    }

    /// M6: spawn (lazily) every candidate for a language on
    /// first open/feature for that language (060 section 4).
    fn ensure_started_for_language(&self, language_id: &str) {
        for id in self.router.servers_for(language_id) {
            self.ensure_started(&id);
        }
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
        // Serialize with did_change/flush (F1/F4): the didOpen
        // text snapshot and the opened_on bookkeeping must not
        // race a concurrent edit or flush.
        let _guard = self.flush_lock.lock();
        // F5: a fresh Ready means a fresh process (initial
        // spawn, watchdog restart, or restart after a clean
        // shutdown). Any opened_on entry for this server is
        // stale (a clean shutdown never fired on_disconnect),
        // so forget it and let ensure_open_locked reopen below.
        self.forget_server_opened(server_id);
        let Some(sup) = self.supervisor(server_id) else {
            return;
        };
        let caps = sup.capabilities();
        for doc in self.sync.open_docs() {
            let lang = match self.doc_languages.lock().get(&doc).cloned() {
                Some(l) => l,
                None => continue,
            };
            let first = self.router.servers_for(&lang).into_iter().next();
            let is_primary = first.as_deref() == Some(server_id);
            // M3: only documents whose primary server is this one
            // get this server's encoding/kind/save registration.
            // Other docs keep params of their own primary.
            if is_primary {
                self.sync
                    .set_server_params(doc, caps.encoding, caps.sync_kind);
                self.sync.register_save(
                    doc,
                    caps.will_save,
                    caps.did_save,
                    caps.did_save_include_text,
                );
            }
            // F4/F5: (re)open the doc on this server when it is
            // the primary or a didOpen was previously wanted
            // here (e.g. retained across shutdown/restart). A
            // queue-full failure stays in open_wanted for the
            // next flush retry (F6).
            let wanted = self
                .open_wanted
                .lock()
                .get(&doc)
                .is_some_and(|s| s.contains(server_id));
            if is_primary || wanted {
                let _ = self.ensure_open_locked(doc, server_id);
            }
        }
        // W13 M1: a fresh Ready server may make pending edits
        // flushable that a stopped debounce timer gave up on,
        // so kick a flush under the same lock and re-arm the
        // timer for anything not yet due (re-arm path: this
        // kick replaces the old timer's any_pending re-arm).
        // The weak upgrade is None in hand-built test inners;
        // the locked flush alone covers already-due pending.
        let _ = self.flush_inner_locked(false);
        if let Some(arc) = self.self_weak.lock().clone().and_then(|w| w.upgrade()) {
            Client::schedule_flush_timer(&arc);
        }
    }

    fn on_disconnect(&self, server_id: &str) {
        // F4: this server no longer holds any document; forget
        // its opened state so the next use reopens with a fresh
        // didOpen. open_wanted is retained for the restart.
        self.forget_server_opened(server_id);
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

    /// Sends didOpen for (doc, server) unless already open
    /// there. Caller must hold flush_lock. Returns Ok(true)
    /// when the server is open on the doc (freshly or
    /// previously), Ok(false) when it cannot be opened right
    /// now (server not Ready / doc closed), and Err only when
    /// the didOpen enqueue itself failed (queue-full: the
    /// server stays in open_wanted and flush retries, F6).
    /// Marked open ONLY after a successful enqueue.
    fn ensure_open_locked(&self, doc: DocId, server_id: &str) -> ScodeResult<bool> {
        if self
            .opened_on
            .lock()
            .get(&doc)
            .is_some_and(|m| m.contains_key(server_id))
        {
            return Ok(true);
        }
        let Some(opened) = self.sync.reopen_params(doc) else {
            return Ok(false);
        };
        self.open_wanted
            .lock()
            .entry(doc)
            .or_default()
            .insert(server_id.into());
        if !opened.enabled {
            // Large-file gated: didOpen is never sent; record
            // the doc as satisfied so retries do not spin.
            let v = self.sync.text_version_of(doc).unwrap_or(opened.version);
            self.opened_on
                .lock()
                .entry(doc)
                .or_default()
                .insert(server_id.into(), v);
            return Ok(true);
        }
        let Some(sup) = self.supervisor(server_id) else {
            return Ok(false);
        };
        if sup.status().state != ServerState::Ready {
            return Ok(false);
        }
        match self.send_open_params(server_id, &opened) {
            Ok(()) => {
                // The didOpen text covers every edit up to the
                // current text version, even ones not yet
                // committed to the primary sync version.
                let v = self.sync.text_version_of(doc).unwrap_or(opened.version);
                self.opened_on
                    .lock()
                    .entry(doc)
                    .or_default()
                    .insert(server_id.into(), v);
                Ok(true)
            }
            Err(e) => Err(e),
        }
    }

    fn opened_servers(&self, doc: DocId) -> Vec<Box<str>> {
        let mut ids: Vec<Box<str>> = match self.opened_on.lock().get(&doc) {
            Some(m) => m.keys().cloned().collect(),
            None => Vec::new(),
        };
        ids.sort();
        ids
    }

    fn forget_server_opened(&self, server_id: &str) {
        for servers in self.opened_on.lock().values_mut() {
            servers.remove(server_id);
        }
    }

    fn forget_opened(&self, doc: DocId, server_id: &str) {
        if let Some(m) = self.opened_on.lock().get_mut(&doc) {
            m.remove(server_id);
        }
    }

    fn set_opened_version(&self, doc: DocId, server_id: &str, version: i32) {
        if let Some(m) = self.opened_on.lock().get_mut(&doc)
            && let Some(slot) = m.get_mut(server_id)
        {
            *slot = version;
        }
    }

    /// Retries owed didOpens (F6) for every open doc: the
    /// primary always, plus any server a didOpen was wanted on.
    /// Caller must hold flush_lock.
    fn retry_pending_opens_locked(&self) {
        for doc in self.sync.open_docs() {
            let Some(lang) = self.doc_languages.lock().get(&doc).cloned() else {
                continue;
            };
            let mut candidates: HashSet<Box<str>> = match self.open_wanted.lock().get(&doc) {
                Some(s) => s.clone(),
                None => HashSet::new(),
            };
            if let Some(first) = self.router.servers_for(&lang).into_iter().next() {
                candidates.insert(first);
            }
            for sid in candidates {
                if self
                    .opened_on
                    .lock()
                    .get(&doc)
                    .is_some_and(|m| m.contains_key(sid.as_ref()))
                {
                    continue;
                }
                match self.supervisor(&sid) {
                    Some(sup) if sup.status().state == ServerState::Ready => {
                        let _ = self.ensure_open_locked(doc, &sid);
                    }
                    Some(_) => {
                        self.open_wanted.lock().entry(doc).or_default().insert(sid);
                    }
                    None => {}
                }
            }
        }
    }

    /// Total queued didChange entries across open docs (W13
    /// M1 timer progress detection: a flush that committed
    /// anything, including an Err-partial flush, reduces it).
    fn total_pending(&self) -> usize {
        self.sync
            .open_docs()
            .iter()
            .map(|d| self.sync.pending_count(*d))
            .sum()
    }

    /// Whether any owed didOpen targets a Ready server (the
    /// flush timer keeps retrying only in that case).
    fn has_pending_open_ready(&self) -> bool {
        for (doc, wanted) in self.open_wanted.lock().iter() {
            if !self.sync.is_open(*doc) {
                continue;
            }
            for sid in wanted.iter() {
                let opened = self
                    .opened_on
                    .lock()
                    .get(doc)
                    .is_some_and(|m| m.contains_key(sid.as_ref()));
                if opened {
                    continue;
                }
                if let Some(sup) = self.supervisor(sid)
                    && sup.status().state == ServerState::Ready
                {
                    return true;
                }
            }
        }
        false
    }

    /// Tears down all supervisors exactly once (Drop path, M7):
    /// drains the supervisor map (breaking the hook cycle),
    /// clears owner hooks, and spawns graceful shutdowns.
    fn begin_shutdown(&self) {
        if self.shutting_down.swap(true, Ordering::SeqCst) {
            return;
        }
        let sups: Vec<Arc<ServerSupervisor>> = std::mem::take(&mut *self.supervisors.lock())
            .into_values()
            .collect();
        for sup in sups {
            sup.clear_hooks();
            if sup.status().state == ServerState::Stopped {
                continue;
            }
            // Spawn can fail (panic) if the runtime is already
            // shut down; Drop must never panic.
            let runtime = self.runtime.clone();
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                runtime.spawn(async move {
                    let _ = sup.shutdown().await;
                });
            }));
        }
        self.live_handles.lock().clear();
    }

    /// Flush entry point: the whole take + enqueue +
    /// commit/requeue sequence runs under flush_lock, so a
    /// concurrent did_change can never land between peek and
    /// commit (F1) and didOpen-ensure can never race a flush
    /// (F4/F6).
    fn flush_documents_inner(&self, force: bool) -> ScodeResult<usize> {
        let _guard = self.flush_lock.lock();
        self.flush_inner_locked(force)
    }

    fn flush_inner_locked(&self, force: bool) -> ScodeResult<usize> {
        let now = Instant::now();
        // F6: owed didOpens retry before any didChange moves.
        self.retry_pending_opens_locked();
        // Peek (clone) semantics: the drain alternative was
        // measured slower (see W10 report opt #2) and peek
        // clones are bounded by the 200-change collapse.
        let pending = self.sync.flush_due(now, force)?;
        let mut committed: Vec<DidChangeOut> = Vec::new();
        let mut first_err: Option<ScodeError> = None;
        for change in pending {
            let Some(doc) = self.uri_map.lock().get(change.uri.as_ref()).copied() else {
                continue;
            };
            // F4: fan out only to servers this doc is opened
            // on. A server whose encoding differs from the
            // sync encoding would misread the ranges, so it is
            // invalidated instead (next feature use reopens it
            // with a fresh full-text didOpen).
            let sync_enc = self.sync.encoding_of(doc);
            let mut targets: Vec<Box<str>> = Vec::new();
            for sid in self.opened_servers(doc) {
                match self.supervisor(&sid) {
                    Some(sup) if sup.status().state == ServerState::Ready => {
                        if sync_enc.is_some()
                            && sup.capabilities().encoding
                                != sync_enc.unwrap_or(PositionEncoding::Utf16)
                        {
                            self.forget_opened(doc, &sid);
                            continue;
                        }
                        targets.push(sid);
                    }
                    _ => {
                        self.forget_opened(doc, &sid);
                    }
                }
            }
            if targets.is_empty() {
                // Not committed: stays pending for the next flush.
                continue;
            }
            let mut all_ok = true;
            for sid in &targets {
                // Per-server gate: a server that already holds
                // this version (earlier partial flush) is
                // skipped, so retries never double-apply.
                let already = self
                    .opened_on
                    .lock()
                    .get(&doc)
                    .and_then(|m| m.get(sid.as_ref()))
                    .copied()
                    .unwrap_or(i32::MIN)
                    >= change.version;
                if already {
                    continue;
                }
                let Some(sup) = self.supervisor(sid) else {
                    all_ok = false;
                    continue;
                };
                let Some(conn) = sup.connection() else {
                    all_ok = false;
                    continue;
                };
                if sup.status().state != ServerState::Ready {
                    all_ok = false;
                    continue;
                }
                let send_result = match change.uri.parse::<lsp_types::Url>() {
                    Ok(uri) => {
                        let params = lsp_types::DidChangeTextDocumentParams {
                            text_document: lsp_types::VersionedTextDocumentIdentifier {
                                uri,
                                version: change.version,
                            },
                            content_changes: change
                                .changes
                                .iter()
                                .map(|c| lsp_types::TextDocumentContentChangeEvent {
                                    range: c.range,
                                    range_length: None,
                                    text: (*c.text).to_owned(),
                                })
                                .collect(),
                        };
                        conn.send_notification_typed("textDocument/didChange", &params)
                    }
                    Err(_) => {
                        let mut content_changes = Vec::with_capacity(change.changes.len());
                        for c in &change.changes {
                            let mut entry = serde_json::Map::new();
                            if let Some(range) = &c.range {
                                entry.insert(
                                    "range".to_string(),
                                    serde_json::to_value(range).unwrap_or(serde_json::Value::Null),
                                );
                            }
                            entry.insert(
                                "text".to_string(),
                                serde_json::Value::String((*c.text).to_owned()),
                            );
                            content_changes.push(serde_json::Value::Object(entry));
                        }
                        conn.send_notification(
                            "textDocument/didChange",
                            serde_json::json!({
                                "textDocument": {
                                    "uri": &*change.uri,
                                    "version": change.version,
                                },
                                "contentChanges": content_changes,
                            }),
                        )
                    }
                };
                match send_result {
                    Ok(()) => {
                        self.set_opened_version(doc, sid, change.version);
                    }
                    Err(err) => {
                        all_ok = false;
                        if first_err.is_none() {
                            first_err = Some(err);
                        }
                    }
                }
            }
            if all_ok {
                committed.push(change);
            }
            // else: leave pending; the per-server version gate
            // above skips servers that already hold this version
            // on the next flush, so retries never double-apply.
        }
        let sent = committed.len();
        self.sync.commit_flush(&committed, now);
        match first_err {
            Some(err) => Err(err),
            None => Ok(sent),
        }
    }

    fn send_notification_for_doc(
        &self,
        doc: DocId,
        method: &str,
        params: serde_json::Value,
    ) -> ScodeResult<bool> {
        let _guard = self.flush_lock.lock();
        self.send_notification_for_doc_locked(doc, method, params)
    }

    /// Save notifications go to the doc's primary server and
    /// only after that server holds the document (F4 ensure).
    /// Caller must hold flush_lock.
    fn send_notification_for_doc_locked(
        &self,
        doc: DocId,
        method: &str,
        params: serde_json::Value,
    ) -> ScodeResult<bool> {
        let lang = match self.doc_languages.lock().get(&doc).cloned() {
            Some(l) => l,
            None => return Ok(false),
        };
        let Some(server_id) = self.router.servers_for(&lang).into_iter().next() else {
            return Ok(false);
        };
        if !self.ensure_open_locked(doc, &server_id)? {
            return Ok(false);
        }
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

/// Sleep before the next flush-timer attempt (W13 M1).
///
/// Before any failed attempt the exact next-due delay stands,
/// except an overdue/None result floors at the debounce
/// (never the old 1 ms spin on unflushable pending). After
/// failed attempts the sleep is debounce * 2^n, capped at
/// 16x debounce (at least 250 ms, at most 5 s, never below
/// the debounce itself).
fn flush_timer_sleep(
    debounce: Duration,
    next_due: Option<Duration>,
    failed_attempts: u32,
) -> Duration {
    let floor = debounce.max(Duration::from_millis(1));
    let base = match next_due {
        Some(d) if !d.is_zero() => d,
        _ => floor,
    };
    if failed_attempts == 0 {
        return base;
    }
    let mult = 1u32
        .checked_shl(failed_attempts.min(30))
        .unwrap_or(u32::MAX);
    let backoff = floor.saturating_mul(mult);
    let cap = floor
        .saturating_mul(16)
        .max(Duration::from_millis(250))
        .min(Duration::from_secs(5))
        .max(floor);
    base.max(backoff.min(cap))
}

/// Whether the flush timer re-arms after its deadline (W13 M1).
/// Re-arm only with progress this run or new work since the
/// last flush attempt; unflushable pending alone stops the
/// timer (re-arm then comes from did_change, and on_ready
/// kicks a flush when a server becomes Ready).
fn flush_timer_should_rearm(
    made_progress: bool,
    new_work_since_last_flush: bool,
    more_pending: bool,
) -> bool {
    more_pending && (made_progress || new_work_since_last_flush)
}

/// LSP client. Construct with Client::start; feature calls are
/// async (or pending+finish for explicit cancellation).
pub struct Client {
    inner: Arc<ClientInner>,
}

impl Drop for Client {
    /// Dropping the client shuts every server down on the
    /// runtime (shutdown request, then kill) instead of leaking
    /// child processes and watchdog tasks until runtime teardown
    /// (M7). Best-effort: if the runtime is already gone there
    /// is nothing to spawn on and kill_on_drop covers children.
    fn drop(&mut self) {
        self.inner.begin_shutdown();
    }
}

/// Feature capability consulted during routing (M2, 060
/// section 8 first-with-capability).
#[derive(Copy, Clone, PartialEq, Eq)]
enum Capability {
    Completion,
    Hover,
    Definition,
    References,
    Rename,
    Formatting,
    CodeAction,
    WillRenameFiles,
}

impl Capability {
    fn for_method(method: &str) -> Option<Self> {
        match method {
            "textDocument/completion" => Some(Self::Completion),
            "textDocument/hover" => Some(Self::Hover),
            "textDocument/definition" => Some(Self::Definition),
            "textDocument/references" => Some(Self::References),
            "textDocument/rename" | "textDocument/prepareRename" => Some(Self::Rename),
            "textDocument/formatting" => Some(Self::Formatting),
            "textDocument/codeAction" => Some(Self::CodeAction),
            "workspace/willRenameFiles" => Some(Self::WillRenameFiles),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Completion => "completion",
            Self::Hover => "hover",
            Self::Definition => "definition",
            Self::References => "references",
            Self::Rename => "rename",
            Self::Formatting => "formatting",
            Self::CodeAction => "codeAction",
            Self::WillRenameFiles => "willRenameFiles",
        }
    }

    fn present(self, caps: &crate::server::CapabilityCache) -> bool {
        match self {
            Self::Completion => caps.completion,
            Self::Hover => caps.hover,
            Self::Definition => caps.definition,
            Self::References => caps.references,
            Self::Rename => caps.rename,
            Self::Formatting => caps.formatting,
            Self::CodeAction => caps.code_action,
            Self::WillRenameFiles => caps.will_rename_files,
        }
    }
}

fn timeout_choice(choice: Option<Duration>, fallback: Duration) -> Duration {
    match choice {
        Some(d) => d,
        None => fallback,
    }
}

#[derive(serde::Deserialize)]
struct ResponseEnvelope<T> {
    result: Option<T>,
}

fn decode_response<T>(bytes: &[u8], what: &str) -> ScodeResult<Option<T>>
where
    T: serde::de::DeserializeOwned,
{
    let envelope: ResponseEnvelope<T> = serde_json::from_slice(bytes)
        .map_err(|e| ScodeError::new(ErrorCode::Parse, format!("{what} response: {e}")))?;
    Ok(envelope.result)
}

fn decode_prepare_rename(
    bytes: &[u8],
    coords: Option<&DocCoords>,
    enc: PositionEncoding,
) -> ScodeResult<Option<PrepareRenameOut>> {
    if let Ok(Some(allowed)) = decode_response::<bool>(bytes, "prepareRename") {
        if allowed {
            return Ok(None);
        }
        return Err(ScodeError::new(
            ErrorCode::Lsp,
            "prepareRename: position is not renameable (server returned false)",
        )
        .with_detail("textDocument/prepareRename returned false"));
    }
    let Some(resp) = decode_response::<lsp_types::PrepareRenameResponse>(bytes, "prepareRename")?
    else {
        return Err(ScodeError::new(
            ErrorCode::Lsp,
            "prepareRename: position is not renameable (server returned null)",
        )
        .with_detail("textDocument/prepareRename returned null"));
    };
    let (range, placeholder) = match resp {
        lsp_types::PrepareRenameResponse::Range(range) => (range, None),
        lsp_types::PrepareRenameResponse::RangeWithPlaceholder { range, placeholder } => {
            (range, Some(placeholder.into_boxed_str()))
        }
        lsp_types::PrepareRenameResponse::DefaultBehavior { default_behavior } => {
            if default_behavior {
                return Ok(None);
            }
            return Err(ScodeError::new(
                ErrorCode::Lsp,
                "prepareRename: position is not renameable (server returned defaultBehavior false)",
            )
            .with_detail("textDocument/prepareRename returned defaultBehavior false"));
        }
    };
    let converted =
        coords.and_then(|c| crate::positions::lsp_range_to_line_col_range(&range, c, enc).ok());
    Ok(converted.map(|range| PrepareRenameOut { range, placeholder }))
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
            runtime: runtime.clone(),
            flush_timer_active: AtomicBool::new(false),
            did_change_seq: AtomicU64::new(0),
            shutting_down: AtomicBool::new(false),
            flush_lock: Mutex::new(()),
            opened_on: Mutex::new(HashMap::new()),
            open_wanted: Mutex::new(HashMap::new()),
            lazy_starting: Mutex::new(HashSet::new()),
            self_weak: Mutex::new(None),
        });
        *inner.self_weak.lock() = Some(Arc::downgrade(&inner));
        // Version hook for the diagnostics floor (L2): mirrors
        // uri -> last-sent server_version.
        let version_sync = Arc::clone(&inner.sync);
        let version_uri_map = Arc::clone(&inner.uri_map);
        let version_hook: crate::server::VersionHook = Arc::new(move |uri: &str| {
            let doc = version_uri_map.lock().get(uri).copied()?;
            version_sync.server_version(doc)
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
            sup.set_version_hook(Arc::clone(&version_hook));
            inner
                .supervisors
                .lock()
                .insert(recipe.id.clone(), Arc::clone(&sup));
            {
                let _guard = runtime.enter();
                let _watchdog = sup.spawn_watchdog();
            }
            // M6: do NOT spawn here. Servers start lazily on
            // first open/feature for their language (ensure_*
            // paths in open_document/issue).
            let _ = &sup;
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

    /// Stderr ring-buffer snapshot for one server (never logged
    /// verbatim by default).
    #[must_use]
    pub fn server_stderr(&self, server_id: &str) -> Vec<String> {
        self.inner
            .supervisor(server_id)
            .map(|sup| {
                sup.stderr_snapshot()
                    .into_iter()
                    .map(|line| line.to_string())
                    .collect()
            })
            .unwrap_or_default()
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
        // Serialize with flush/did_change (F1/F4): the primary
        // params + didOpen snapshot must not race an edit.
        let _guard = self.inner.flush_lock.lock();
        let opened = self.inner.sync.did_open(doc, uri, language_id, text)?;
        self.inner
            .doc_languages
            .lock()
            .insert(doc, language_id.into());
        self.inner
            .uri_map
            .lock()
            .insert(opened.uri.to_string(), doc);
        // M6 lazy spawn on first open for this language.
        self.inner.ensure_started_for_language(language_id);
        if opened.enabled
            && let Some(primary) = self
                .inner
                .router
                .servers_for(language_id)
                .into_iter()
                .next()
        {
            // F6: the primary didOpen is owed from the start;
            // ensure_open_locked marks it open only after a
            // successful enqueue, and flush/on_ready retry it.
            self.inner
                .open_wanted
                .lock()
                .entry(doc)
                .or_default()
                .insert(primary.clone());
            if let Some(sup) = self.inner.supervisor(&primary)
                && sup.status().state == ServerState::Ready
            {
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
                let _ = self.inner.ensure_open_locked(doc, &primary);
            }
        }
        Ok(opened)
    }

    /// Applies a delta to the mirror and sends any due didChange
    /// (debounce window). Call flush_documents(true) on save.
    pub fn did_change(&self, delta: &DocDelta) -> ScodeResult<()> {
        // F1: mirror update + opportunistic flush are atomic
        // against other flushers and didOpen-ensure.
        let _guard = self.inner.flush_lock.lock();
        self.inner.sync.did_change(delta)?;
        // W13 M1: record new work for the flush timer's
        // deadline re-arm decision (see schedule_flush_timer).
        self.inner.did_change_seq.fetch_add(1, Ordering::SeqCst);
        let _ = self.inner.flush_inner_locked(false);
        // L8: the debounce must fire even if nobody polls again
        // (typing stops): arm the flush timer.
        Self::schedule_flush_timer(&self.inner);
        Ok(())
    }

    /// Arms the single debounce flush timer (L8): sleeps until
    /// the next due time, flushes (which itself re-checks the
    /// window from the last edit), and repeats until nothing is
    /// pending or a 30 s cap elapses.
    ///
    /// W13 M1 no-progress handling: consecutive flushes that
    /// commit nothing (pending with no Ready server) back off
    /// exponentially (see flush_timer_sleep) instead of
    /// spinning at 1 ms, and at the deadline the timer stops
    /// instead of re-arming on any_pending alone. Re-arm then
    /// comes from did_change (new work bumps did_change_seq,
    /// or work due within one debounce window) and from the
    /// on_ready flush kick when a server becomes Ready.
    fn schedule_flush_timer(inner: &Arc<ClientInner>) {
        if inner.flush_timer_active.swap(true, Ordering::SeqCst) {
            return;
        }
        let inner2 = Arc::clone(inner);
        inner.runtime.spawn(async move {
            let debounce = inner2.config.sync_config.debounce;
            let deadline = Instant::now() + Duration::from_secs(30);
            let mut failed_attempts: u32 = 0;
            let mut made_progress = false;
            // Assigned at the start of every attempt below,
            // before any exit path reads it.
            let mut seq_at_last_attempt: u64;
            loop {
                // Opt #5: sleep until the next flush deadline
                // (debounce from the last edit / full interval)
                // instead of a fixed polling interval, which
                // could add a whole extra window of latency.
                // W13 M1: overdue/no-progress sleeps floor at
                // the debounce and then back off exponentially.
                let delay = flush_timer_sleep(
                    debounce,
                    inner2.sync.next_flush_delay(Instant::now()),
                    failed_attempts,
                );
                tokio::time::sleep(delay).await;
                seq_at_last_attempt = inner2.did_change_seq.load(Ordering::SeqCst);
                let pending_before = inner2.total_pending();
                let sent = inner2.flush_documents_inner(false).unwrap_or(0);
                let progress = sent > 0 || inner2.total_pending() < pending_before;
                if progress {
                    made_progress = true;
                    failed_attempts = 0;
                }
                let more = inner2.sync.any_pending() || inner2.has_pending_open_ready();
                if !progress && more {
                    failed_attempts = failed_attempts.saturating_add(1);
                }
                if !more || Instant::now() >= deadline {
                    break;
                }
            }
            inner2.flush_timer_active.store(false, Ordering::SeqCst);
            let more = inner2.sync.any_pending() || inner2.has_pending_open_ready();
            // New work since the last attempt started, or work
            // due inside one debounce window (an edit that
            // landed just before the final attempt and was not
            // due at its peek): both must keep a timer alive.
            // Overdue unflushable pending reports exactly the
            // debounce, so a strict less-than distinguishes it.
            let due_within_window = matches!(
                inner2.sync.next_flush_delay(Instant::now()),
                Some(d) if !d.is_zero() && d < debounce
            );
            let new_work = due_within_window
                || inner2.did_change_seq.load(Ordering::SeqCst) != seq_at_last_attempt;
            if flush_timer_should_rearm(made_progress, new_work, more) {
                Client::schedule_flush_timer(&inner2);
            }
        });
    }

    /// Flushes pending didChange notifications (respecting the
    /// debounce/full-interval unless force). Returns count sent.
    /// Peek/commit: only notifications actually enqueued to a
    /// Ready server are committed in the sync layer (H1).
    pub fn flush_documents(&self, force: bool) -> ScodeResult<usize> {
        self.inner.flush_documents_inner(force)
    }

    /// Closes a document: drops pending sync changes, cancels its
    /// in-flight requests, clears its diagnostics.
    pub fn close_document(&self, doc: DocId) -> ScodeResult<()> {
        let _guard = self.inner.flush_lock.lock();
        let opened_servers = self.inner.opened_servers(doc);
        let closed = self.inner.sync.did_close(doc)?;
        // F4: didClose goes only to servers that actually hold
        // the document (didOpen was enqueued there).
        for server_id in &opened_servers {
            if let Some(sup) = self.inner.supervisor(server_id)
                && sup.status().state == ServerState::Ready
                && let Some(conn) = sup.connection()
            {
                let _ = conn.send_notification(
                    "textDocument/didClose",
                    serde_json::json!({ "textDocument": { "uri": closed.uri.as_ref() } }),
                );
            }
        }
        self.inner.doc_languages.lock().remove(&doc);
        self.inner.uri_map.lock().remove(closed.uri.as_ref());
        self.inner.opened_on.lock().remove(&doc);
        self.inner.open_wanted.lock().remove(&doc);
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

    /// Merged diagnostics generation for a uri (W14 task 2):
    /// strictly increases on every accepted publish from any
    /// server, even a byte-identical republish; 0 = never.
    #[must_use]
    pub fn diagnostics_generation(&self, uri: &str) -> u64 {
        self.inner.diagnostics.uri_generation(uri)
    }

    /// Diagnostics waited out over the 150 ms debounce: resolves
    /// once no new publish arrived for 150 ms (bounded wait).
    pub async fn diagnostics_debounced(&self, uri: &str) -> Vec<DiagnosticOut> {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let notified = self.inner.diagnostics.change_waiter();
            let snap = self.inner.diagnostics.snapshot_shared(uri);
            let wait_until = match self.inner.diagnostics.last_update(uri) {
                Some(last) => {
                    let expiry = last + Duration::from_millis(150);
                    if Instant::now() >= expiry {
                        return snap.to_vec();
                    }
                    expiry.min(deadline)
                }
                None => return snap.to_vec(),
            };
            if Instant::now() >= deadline {
                return snap.to_vec();
            }
            let remaining = wait_until.saturating_duration_since(Instant::now());
            let _ = tokio::time::timeout(remaining, notified).await;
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

    /// Number of live (unresolved) request handles currently
    /// tracked (H3 diagnostics; must return to 0 as pendings
    /// finish or drop).
    #[must_use]
    pub fn live_handle_count(&self) -> usize {
        self.inner.live_handles.lock().len()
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
        responded_at: Revision,
        convert: F,
    ) -> ScodeResult<Issued<T>>
    where
        F: Fn(Vec<u8>) -> ScodeResult<T> + Send + Sync + 'static,
    {
        // M6: first feature for a language lazily spawns its
        // servers; M2: route to the first Ready server that
        // actually declares this method's capability.
        self.inner.ensure_started_for_language(language_id);
        let capability = Capability::for_method(method);
        let ready_with_cap = |id: &str| -> bool {
            match self.inner.supervisor(id) {
                Some(sup) => {
                    sup.status().state == ServerState::Ready
                        && match capability {
                            Some(cap) => cap.present(&sup.capabilities()),
                            None => true,
                        }
                }
                None => false,
            }
        };
        let server_id = match capability {
            Some(_) => self
                .inner
                .router
                .first_with_capability(language_id, &ready_with_cap),
            None => self
                .inner
                .router
                .servers_for(language_id)
                .into_iter()
                .find(|id| ready_with_cap(id)),
        }
        .ok_or_else(|| {
            // Distinguish unknown language from not-ready /
            // no-capable-server.
            if self.inner.router.servers_for(language_id).is_empty() {
                ScodeError::new(
                    ErrorCode::Unsupported,
                    format!("no language server for language `{language_id}`"),
                )
            } else if let Some(cap) = capability {
                ScodeError::new(
                    ErrorCode::Unsupported,
                    format!(
                        "no ready server with {} capability for `{language_id}`",
                        cap.name()
                    ),
                )
                .with_retryable(true)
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
        // F4: the chosen server must hold this document before
        // it sees a feature request. The flush lock is held
        // across ensure + send so a concurrent didChange
        // cannot interleave between the didOpen and the
        // feature frame. responded_at was captured by the
        // caller BEFORE params were built (owner note), so an
        // edit landing after that capture stale-drops the
        // response even when it lands before this send.
        let _flush_guard = match doc {
            Some(d) => {
                let guard = self.inner.flush_lock.lock();
                if !self.inner.sync.is_open(d) {
                    return Err(ScodeError::new(
                        ErrorCode::NotFound,
                        format!("document {d} is not open"),
                    ));
                }
                match self.inner.ensure_open_locked(d, &server_id) {
                    Ok(true) => Some(guard),
                    Ok(false) => {
                        return Err(ScodeError::new(
                            ErrorCode::Lsp,
                            format!("server {server_id} has not opened the document yet"),
                        )
                        .with_retryable(true));
                    }
                    Err(e) => return Err(e),
                }
            }
            None => None,
        };
        let (wire_id, rx) = conn.send_request(method, params)?;
        let request_id = self.inner.router.next_request_id();
        let handle = RequestHandle::new(request_id, wire_id, &server_id);
        {
            let conn2 = Arc::clone(&conn);
            handle.set_cancel_hook(Arc::new(move || {
                conn2.cancel_wire(wire_id);
            }));
        }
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
        // H3: live-handle bookkeeping is removed on finish AND
        // on drop (Pending cleanup), via a Weak inner so the
        // cleanup never pins the client. The cancel hook (which
        // captures the ServerConn) is likewise cleared then.
        {
            let weak_inner = Arc::downgrade(&self.inner);
            let cleanup_id = request_id;
            let cleanup_doc = doc;
            pending.set_on_forget(Arc::new(move || {
                if let Some(inner) = weak_inner.upgrade() {
                    inner.live_handles.lock().remove(&cleanup_id);
                    if let Some(d) = cleanup_doc
                        && let Some(handles) = inner.doc_handles.lock().get_mut(&d)
                    {
                        handles.retain(|h| h.id() != cleanup_id);
                    }
                }
            }));
        }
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
        responded_at: Revision,
        convert: F,
    ) -> ScodeResult<T>
    where
        F: Fn(Vec<u8>) -> ScodeResult<T> + Send + Sync + 'static,
    {
        let issued = self.issue(
            doc,
            language_id,
            method,
            params,
            coalesce_key,
            timeout,
            responded_at,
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

    /// Captures the document revision BEFORE request params
    /// are built from it (W9 owner note): any edit after this
    /// point makes the eventual response stale instead of
    /// being silently adopted by a post-send capture.
    fn capture_rev(&self, doc: DocId) -> Revision {
        match self.inner.sync.client_revision(doc) {
            Some(r) => r,
            None => Revision::ZERO,
        }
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

    /// First Ready server for a language declaring `capability`
    /// (M2; used to pick the encoding before issue() re-picks
    /// deterministically the same way).
    fn server_id_for_capability(
        &self,
        language_id: &str,
        capability: Capability,
    ) -> ScodeResult<Box<str>> {
        self.inner.ensure_started_for_language(language_id);
        self.inner
            .router
            .first_with_capability(language_id, &|id| match self.inner.supervisor(id) {
                Some(sup) => {
                    sup.status().state == ServerState::Ready
                        && capability.present(&sup.capabilities())
                }
                None => false,
            })
            .ok_or_else(|| {
                ScodeError::new(
                    ErrorCode::Unsupported,
                    format!(
                        "no ready server with {} capability for `{language_id}`",
                        capability.name()
                    ),
                )
                .with_retryable(true)
            })
    }

    #[allow(dead_code)]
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
    ) -> ScodeResult<Pending<CompletionOut>> {
        let responded_at = self.capture_rev(doc);
        let (uri, lang) = self.uri_and_lang(doc)?;
        let server_id = self.server_id_for_capability(&lang, Capability::Completion)?;
        let enc = self.encoding_for(&server_id);
        let position = self.inner.position_for(doc, pos, enc)?;
        let coords = self.inner.sync.coords(doc);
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
            responded_at,
            move |bytes| {
                let resp = decode_response::<lsp_types::CompletionResponse>(&bytes, "completion")?;
                Ok(match resp {
                    Some(r) => convert_completion(r, coords.as_deref(), enc),
                    None => CompletionOut {
                        items: Vec::new(),
                        is_incomplete: false,
                    },
                })
            },
        )?;
        Ok(issued.pending)
    }

    /// Completion convenience wrapper (pending + finish).
    pub async fn completion(&self, doc: DocId, pos: LineCol) -> ScodeResult<CompletionOut> {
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
        let responded_at = self.capture_rev(doc);
        let (uri, lang) = self.uri_and_lang(doc)?;
        let server_id = self.server_id_for_capability(&lang, Capability::Hover)?;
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
            responded_at,
            move |bytes| {
                let hover = decode_response::<lsp_types::Hover>(&bytes, "hover")?;
                Ok(hover.map(|h| convert_hover(&h, coords.as_deref(), enc)))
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
        let responded_at = self.capture_rev(doc);
        let (uri, lang) = self.uri_and_lang(doc)?;
        let server_id = self.server_id_for_capability(&lang, Capability::Definition)?;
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
            responded_at,
            move |v| inner_locations(&inner, v, true, enc),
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
        let responded_at = self.capture_rev(doc);
        let (uri, lang) = self.uri_and_lang(doc)?;
        let server_id = self.server_id_for_capability(&lang, Capability::References)?;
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
            responded_at,
            move |v| inner_locations(&inner, v, false, enc),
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
        self.formatting_pending_with_options(doc, 4, true)
    }

    /// Formatting (pending) with explicit server options.
    pub fn formatting_pending_with_options(
        &self,
        doc: DocId,
        tab_size: u32,
        insert_spaces: bool,
    ) -> ScodeResult<Pending<Vec<IncomingTextEdit>>> {
        let responded_at = self.capture_rev(doc);
        let (uri, lang) = self.uri_and_lang(doc)?;
        let server_id = self.server_id_for_capability(&lang, Capability::Formatting)?;
        let enc = self.encoding_for(&server_id);
        let coords = self.inner.sync.coords(doc);
        let issued = self.issue(
            Some(doc),
            &lang,
            "textDocument/formatting",
            serde_json::json!({
                "textDocument": { "uri": uri },
                "options": { "tabSize": tab_size, "insertSpaces": insert_spaces }
            }),
            None,
            timeout_choice(
                self.inner.config.feature_timeouts.formatting,
                self.inner.config.request_timeout,
            ),
            responded_at,
            move |bytes| {
                let edits = match decode_response::<Vec<lsp_types::TextEdit>>(&bytes, "formatting")?
                {
                    Some(edits) => edits,
                    None => return Ok(Vec::new()),
                };
                let mut out = Vec::with_capacity(edits.len());
                for e in edits {
                    // M1: unconvertible ranges drop the edit.
                    let range = match &coords {
                        Some(c) => {
                            match crate::positions::lsp_range_to_line_col_range(&e.range, c, enc) {
                                Ok(v) => v,
                                Err(_) => continue,
                            }
                        }
                        // F7: no mirror to validate against; drop
                        // the edit instead of fabricating a range.
                        None => continue,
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
        self.formatting_with_options(doc, 4, true).await
    }

    /// Formatting convenience wrapper with explicit server options.
    pub async fn formatting_with_options(
        &self,
        doc: DocId,
        tab_size: u32,
        insert_spaces: bool,
    ) -> ScodeResult<Vec<IncomingTextEdit>> {
        let pending = self.formatting_pending_with_options(doc, tab_size, insert_spaces)?;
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
        let responded_at = self.capture_rev(doc);
        let (uri, lang) = self.uri_and_lang(doc)?;
        let server_id = self.server_id_for_capability(&lang, Capability::CodeAction)?;
        let enc = self.encoding_for(&server_id);
        let position = self.inner.position_for(doc, pos, enc)?;
        let lsp_range = self.inner.range_for(doc, range, enc)?;
        // Opt #1: shared snapshot (one Arc clone, not a deep Vec clone).
        let diags = self.inner.diagnostics.snapshot_shared(&uri);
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
            responded_at,
            {
                let inner_ca = Arc::clone(&self.inner);
                move |bytes| {
                    let actions = match decode_response::<Vec<lsp_types::CodeActionOrCommand>>(
                        &bytes,
                        "codeAction",
                    )? {
                        Some(actions) => actions,
                        None => return Ok(Vec::new()),
                    };
                    let mut out: Vec<CodeActionOut> = Vec::with_capacity(actions.len());
                    for a in actions {
                        match a {
                            lsp_types::CodeActionOrCommand::CodeAction(ca) => {
                                let command = ca.command.map(|c| CommandOut {
                                    title: c.title.into_boxed_str(),
                                    command: c.command.into_boxed_str(),
                                    arguments: c.arguments.unwrap_or_default(),
                                });
                                let edit = match ca.edit {
                                    Some(we) => {
                                        let resolver_inner = Arc::clone(&inner_ca);
                                        let resolver =
                                            move |u: &str| resolver_inner.coords_for_uri(u);
                                        let ops = convert_workspace_edit(&we, &resolver, enc)?;
                                        if ops.is_empty() {
                                            None
                                        } else {
                                            let source = ClientFileOps {
                                                inner: Arc::clone(&inner_ca),
                                            };
                                            Some(plan_workspace_edit(
                                                &ops,
                                                &source,
                                                &inner_ca.policy,
                                            )?)
                                        }
                                    }
                                    None => None,
                                };
                                out.push(CodeActionOut {
                                    title: ca.title.into_boxed_str(),
                                    kind: ca.kind.map(|k| k.as_str().to_string().into_boxed_str()),
                                    edit,
                                    command,
                                });
                            }
                            lsp_types::CodeActionOrCommand::Command(cmd) => {
                                let title: Box<str> = cmd.title.clone().into_boxed_str();
                                out.push(CodeActionOut {
                                    title,
                                    kind: None,
                                    edit: None,
                                    command: Some(CommandOut {
                                        title: cmd.title.into_boxed_str(),
                                        command: cmd.command.into_boxed_str(),
                                        arguments: cmd.arguments.unwrap_or_default(),
                                    }),
                                });
                            }
                        }
                    }
                    Ok(out)
                }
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

    /// `textDocument/prepareRename`: `Ok(None)` when the
    /// ready server does not advertise `prepareProvider`
    /// (callers fall back to a local word computation); an
    /// unconvertible range also yields `Ok(None)`, matching
    /// the rename path's prepare handling. A `null`, `false`
    /// or `defaultBehavior: false` answer is `E_LSP`: the
    /// position is not renameable and no rename is sent.
    pub async fn prepare_rename(
        &self,
        doc: DocId,
        pos: LineCol,
    ) -> ScodeResult<Option<PrepareRenameOut>> {
        let responded_at = self.capture_rev(doc);
        let (uri, lang) = self.uri_and_lang(doc)?;
        let server_id = self.server_id_for_capability(&lang, Capability::Rename)?;
        let advertised = self
            .inner
            .supervisor(&server_id)
            .is_some_and(|sup| sup.capabilities().prepare_rename);
        if !advertised {
            return Ok(None);
        }
        let enc = self.encoding_for(&server_id);
        let position = self.inner.position_for(doc, pos, enc)?;
        let coords = self.inner.sync.coords(doc);
        self.call(
            Some(doc),
            &lang,
            "textDocument/prepareRename",
            serde_json::json!({ "textDocument": { "uri": uri }, "position": position }),
            None,
            timeout_choice(
                self.inner.config.feature_timeouts.rename,
                self.inner.config.request_timeout,
            ),
            responded_at,
            move |bytes| decode_prepare_rename(&bytes, coords.as_deref(), enc),
        )
        .await
    }

    /// Rename: prepareRename then rename, returning a validated
    /// ApplyPlan (execution is the workspace layer's job via
    /// features::execute_plan with a FileOps).
    pub async fn rename(&self, doc: DocId, pos: LineCol, new_name: &str) -> ScodeResult<ApplyPlan> {
        let responded_at = self.capture_rev(doc);
        let (uri, lang) = self.uri_and_lang(doc)?;
        let server_id = self.server_id_for_capability(&lang, Capability::Rename)?;
        let enc = self.encoding_for(&server_id);
        let position = self.inner.position_for(doc, pos, enc)?;
        let coords = self.inner.sync.coords(doc);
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
                responded_at,
                move |bytes| {
                    decode_prepare_rename(&bytes, coords.as_deref(), enc)
                        .map(|prepared| prepared.map(|out| out.range))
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
                responded_at,
                |bytes| match decode_response::<lsp_types::WorkspaceEdit>(&bytes, "rename")? {
                    Some(edit) => Ok(edit),
                    None => Err(ScodeError::new(
                        ErrorCode::Parse,
                        "rename response: null result",
                    )),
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

    /// `workspace/willRenameFiles` (W13 wrapper): asks a Ready
    /// server advertising the capability for pre-rename edits and
    /// returns them as a validated plan (`None` for a null/empty
    /// edit). `E_UNSUPPORTED` (retryable) when no Ready server
    /// declares it; callers fall back to didClose/didOpen.
    pub async fn will_rename_files(
        &self,
        language_id: &str,
        old_uri: &str,
        new_uri: &str,
    ) -> ScodeResult<Option<ApplyPlan>> {
        let server_id = self.server_id_for_capability(language_id, Capability::WillRenameFiles)?;
        let enc = self.encoding_for(&server_id);
        let inner = Arc::clone(&self.inner);
        self.call(
            None,
            language_id,
            "workspace/willRenameFiles",
            serde_json::json!({ "files": [{ "oldUri": old_uri, "newUri": new_uri }] }),
            None,
            self.inner.config.request_timeout,
            Revision::ZERO,
            move |bytes| {
                let edit =
                    match decode_response::<lsp_types::WorkspaceEdit>(&bytes, "willRenameFiles")? {
                        Some(edit) => edit,
                        None => return Ok(None),
                    };
                let resolver_inner = Arc::clone(&inner);
                let resolver = move |u: &str| resolver_inner.coords_for_uri(u);
                let ops = convert_workspace_edit(&edit, &resolver, enc)?;
                if ops.is_empty() {
                    return Ok(None);
                }
                let source = ClientFileOps {
                    inner: Arc::clone(&inner),
                };
                Ok(Some(plan_workspace_edit(&ops, &source, &inner.policy)?))
            },
        )
        .await
    }

    /// `workspace/didRenameFiles` (W13 wrapper): notifies every
    /// Ready server advertising it and re-points the local sync
    /// mirror at the new URI. Returns whether any server was
    /// notified; `false` means callers should fall back to
    /// didClose/didOpen for open documents. An unparseable new
    /// URI, or a new URI held by another open document, is an
    /// error returned before any server is notified, leaving
    /// the sync mirror and uri map untouched; the mirror is
    /// re-pointed only when a server was actually notified and
    /// the rename succeeds. The whole validate, notify and
    /// repoint sequence runs under flush_lock, serialized
    /// against flush, open and close.
    pub fn did_rename_files(&self, old_uri: &str, new_uri: &str) -> ScodeResult<bool> {
        let _guard = self.inner.flush_lock.lock();
        let canonical_new = crate::sync::canonical_document_uri(new_uri)?;
        let verbatim_doc = self.inner.uri_map.lock().get(old_uri).copied();
        let (doc, old_key) = match verbatim_doc {
            Some(d) => (Some(d), old_uri.to_string()),
            None => {
                let canonical_old = crate::sync::canonical_or_verbatim_uri(old_uri);
                match self
                    .inner
                    .uri_map
                    .lock()
                    .get(canonical_old.as_str())
                    .copied()
                {
                    Some(d) => (Some(d), canonical_old),
                    None => (None, old_uri.to_string()),
                }
            }
        };
        if let Some(d) = doc {
            self.inner.sync.validate_rename_uri(d, &canonical_new)?;
        }
        let sups: Vec<Arc<ServerSupervisor>> =
            self.inner.supervisors.lock().values().cloned().collect();
        let mut sent = false;
        for sup in &sups {
            if sup.status().state != ServerState::Ready || !sup.capabilities().did_rename_files {
                continue;
            }
            if let Some(conn) = sup.connection()
                && conn
                    .send_notification(
                        "workspace/didRenameFiles",
                        serde_json::json!({
                            "files": [{
                                "oldUri": old_key.as_str(),
                                "newUri": canonical_new.as_ref()
                            }]
                        }),
                    )
                    .is_ok()
            {
                sent = true;
            }
        }
        if sent && let Some(d) = doc {
            self.inner.sync.rename_uri(d, &canonical_new)?;
            let mut map = self.inner.uri_map.lock();
            map.remove(old_key.as_str());
            map.insert(canonical_new.to_string(), d);
        }
        Ok(sent)
    }

    /// `workspace/didCreateFiles` (W15 L2): notifies every Ready
    /// server advertising it. Returns whether any server was
    /// notified.
    pub fn did_create_files(&self, uris: &[&str]) -> ScodeResult<bool> {
        if uris.is_empty() {
            return Ok(false);
        }
        let files: Vec<serde_json::Value> = uris
            .iter()
            .map(|u| serde_json::json!({ "uri": u }))
            .collect();
        let sups: Vec<Arc<ServerSupervisor>> =
            self.inner.supervisors.lock().values().cloned().collect();
        let mut sent = false;
        for sup in &sups {
            if sup.status().state != ServerState::Ready || !sup.capabilities().did_create_files {
                continue;
            }
            if let Some(conn) = sup.connection()
                && conn
                    .send_notification(
                        "workspace/didCreateFiles",
                        serde_json::json!({ "files": files }),
                    )
                    .is_ok()
            {
                sent = true;
            }
        }
        Ok(sent)
    }

    /// `workspace/didDeleteFiles` (W13 wrapper): notifies every
    /// Ready server advertising it. Returns whether any server
    /// was notified.
    pub fn did_delete_files(&self, uris: &[&str]) -> ScodeResult<bool> {
        if uris.is_empty() {
            return Ok(false);
        }
        let files: Vec<serde_json::Value> = uris
            .iter()
            .map(|u| serde_json::json!({ "uri": u }))
            .collect();
        let sups: Vec<Arc<ServerSupervisor>> =
            self.inner.supervisors.lock().values().cloned().collect();
        let mut sent = false;
        for sup in &sups {
            if sup.status().state != ServerState::Ready || !sup.capabilities().did_delete_files {
                continue;
            }
            if let Some(conn) = sup.connection()
                && conn
                    .send_notification(
                        "workspace/didDeleteFiles",
                        serde_json::json!({ "files": files }),
                    )
                    .is_ok()
            {
                sent = true;
            }
        }
        Ok(sent)
    }

    /// Builds a FileOps adapter over mirrored docs + disk (for
    /// execute_plan on closed files; open-doc writes go through
    /// the editor in the real app and are rejected here).
    /// Executes a plan with this client's path policy
    /// re-checked at execute time (L3/H2 checked variant).
    pub fn execute_plan(&self, plan: &ApplyPlan) -> ScodeResult<()> {
        crate::features::execute_plan_with_policy(
            plan,
            &ClientFileOps {
                inner: Arc::clone(&self.inner),
            },
            &self.inner.policy,
        )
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
    bytes: Vec<u8>,
    is_definition: bool,
    enc: PositionEncoding,
) -> ScodeResult<Vec<LocationOut>> {
    let mut raw: Vec<(String, lsp_types::Range)> = Vec::new();
    if is_definition {
        let parsed = decode_response::<lsp_types::GotoDefinitionResponse>(&bytes, "definition")?;
        match parsed {
            Some(lsp_types::GotoDefinitionResponse::Scalar(loc)) => {
                raw.push((loc.uri.as_str().to_string(), loc.range));
            }
            Some(lsp_types::GotoDefinitionResponse::Array(locs)) => {
                for loc in locs {
                    raw.push((loc.uri.as_str().to_string(), loc.range));
                }
            }
            Some(lsp_types::GotoDefinitionResponse::Link(links)) => {
                for link in links {
                    raw.push((link.target_uri.as_str().to_string(), link.target_range));
                }
            }
            None => {}
        }
    } else {
        let parsed = decode_response::<Vec<lsp_types::Location>>(&bytes, "references")?;
        if let Some(locs) = parsed {
            for loc in locs {
                raw.push((loc.uri.as_str().to_string(), loc.range));
            }
        }
    }
    if raw.len() > 10_000 {
        raw.truncate(10_000);
    }
    let mut out = Vec::with_capacity(raw.len());
    // F7: coords for unmirrored target files are resolved from
    // disk (size-capped) and cached per uri for this response,
    // so garbage ranges are bounds-checked instead of kept.
    let mut disk_cache: HashMap<String, Option<Arc<DocCoords>>> = HashMap::new();
    let mut dropped = 0usize;
    for (uri, range) in raw {
        // F8: an outside-root location is skipped (counted
        // below), mirroring M1's per-location drop; one bad
        // location must not abort the whole response.
        let path = match inner.policy.canonical_inside_uri(&uri) {
            Ok(p) => p,
            Err(_) => {
                dropped += 1;
                continue;
            }
        };
        let coords = match inner.coords_for_uri(&uri) {
            Some(c) => Some(c),
            None => disk_cache
                .entry(uri.clone())
                .or_insert_with(|| {
                    let size_ok = std::fs::metadata(&path)
                        .map(|m| m.len() <= crate::sync::LARGE_FILE_BYTES as u64)
                        .unwrap_or(false);
                    if !size_ok {
                        return None;
                    }
                    std::fs::read_to_string(&path)
                        .ok()
                        .map(|t| Arc::new(DocCoords::new(&t)))
                })
                .clone(),
        };
        // M1/F7: unconvertible ranges (or no resolvable mirror)
        // drop the location.
        let converted = match &coords {
            // L2: decode in the negotiated encoding of the
            // server that answered, not always utf-16.
            Some(c) => match crate::positions::lsp_range_to_line_col_range(&range, c, enc) {
                Ok(v) => v,
                Err(_) => {
                    dropped += 1;
                    continue;
                }
            },
            None => {
                dropped += 1;
                continue;
            }
        };
        out.push(LocationOut {
            uri: uri.into_boxed_str(),
            range: converted,
        });
    }
    if dropped > 0 {
        tracing::warn!(
            dropped,
            "skipped definition/references locations (outside-root or unconvertible)"
        );
    }
    Ok(out)
}

/// FileOps over mirrored documents + the real filesystem.
pub struct ClientFileOps {
    inner: Arc<ClientInner>,
}

impl FileOps for ClientFileOps {
    fn version_of(&self, uri: &str) -> ScodeResult<Option<i32>> {
        let canonical = crate::sync::canonical_or_verbatim_uri(uri);
        let doc = self.inner.uri_map.lock().get(canonical.as_str()).copied();
        match doc {
            Some(d) => Ok(self.inner.sync.server_version(d)),
            None => Ok(None),
        }
    }

    fn read_text(&self, uri: &str) -> ScodeResult<String> {
        let canonical = crate::sync::canonical_or_verbatim_uri(uri);
        if let Some(doc) = self.inner.uri_map.lock().get(canonical.as_str()).copied()
            && let Some(text) = self.inner.sync.text_snapshot(doc)
        {
            return Ok(text);
        }
        // L3: filesystem paths are policy-checked (canonical)
        // at execution time, not just at plan time.
        let path = self.inner.policy.canonical_inside_uri(uri)?;
        std::fs::read_to_string(&path).map_err(ScodeError::from)
    }

    fn write_text(&self, uri: &str, text: &str) -> ScodeResult<()> {
        let canonical = crate::sync::canonical_or_verbatim_uri(uri);
        if self.inner.uri_map.lock().contains_key(canonical.as_str()) {
            return Err(ScodeError::new(
                ErrorCode::Permission,
                "open documents are written through the editor, not FileOps",
            ));
        }
        let path = self.inner.policy.canonical_inside_uri_for_write(uri)?;
        std::fs::write(&path, text).map_err(ScodeError::from)
    }

    fn create_file(&self, uri: &str) -> ScodeResult<()> {
        let path = self.inner.policy.canonical_inside_uri_for_write(uri)?;
        // F2: create_new closes the exists-check/write race.
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(_file) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                Err(ScodeError::conflict(format!("file already exists: {uri}")))
            }
            Err(e) => Err(ScodeError::from(e)),
        }
    }

    fn rename_file(&self, old_uri: &str, new_uri: &str) -> ScodeResult<()> {
        let old = self.inner.policy.canonical_inside_uri_for_write(old_uri)?;
        let new = self.inner.policy.canonical_inside_uri_for_write(new_uri)?;
        // F2: fs::rename would silently overwrite an existing
        // target on unix; refuse first (symlink_metadata sees
        // dangling links too).
        if std::fs::symlink_metadata(&new).is_ok() {
            return Err(ScodeError::conflict(format!(
                "rename target already exists: {new_uri}"
            )));
        }
        std::fs::rename(&old, &new).map_err(ScodeError::from)
    }

    fn delete_file(&self, uri: &str) -> ScodeResult<()> {
        let path = self.inner.policy.canonical_inside_uri_for_write(uri)?;
        std::fs::remove_file(&path).map_err(ScodeError::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::{DiagnosticsStore, HookSlot, SupervisorConfig};
    use scode_proto::{EditList, TextEdit};

    fn m3_runtime_handle() -> tokio::runtime::Handle {
        // Leaked intentionally: test-only runtime whose handle
        // outlives the test process by construction below (the
        // runtime itself is dropped at test end, after inner).
        static RT: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
        let rt = RT.get_or_init(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
        });
        rt.handle().clone()
    }

    #[test]
    fn decode_prepare_rename_bare_bool_and_default_behavior() {
        let coords = DocCoords::new("hello world\n");
        let bare_false = decode_prepare_rename(
            br#"{"jsonrpc":"2.0","id":1,"result":false}"#,
            Some(&coords),
            PositionEncoding::Utf16,
        )
        .expect_err("bare false must be not-renameable");
        assert_eq!(
            bare_false.code,
            ErrorCode::Lsp,
            "bare false: {bare_false:?}"
        );
        assert!(
            bare_false.message.contains("not renameable"),
            "bare false: {bare_false:?}"
        );
        assert_eq!(
            bare_false.detail.as_deref(),
            Some("textDocument/prepareRename returned false")
        );
        assert_eq!(
            decode_prepare_rename(
                br#"{"jsonrpc":"2.0","id":1,"result":true}"#,
                Some(&coords),
                PositionEncoding::Utf16,
            ),
            Ok(None),
            "bare true keeps the local fallback"
        );
        let object_false = decode_prepare_rename(
            br#"{"jsonrpc":"2.0","id":1,"result":{"defaultBehavior":false}}"#,
            Some(&coords),
            PositionEncoding::Utf16,
        )
        .expect_err("defaultBehavior false must be not-renameable");
        assert_eq!(
            object_false.code,
            ErrorCode::Lsp,
            "objfalse: {object_false:?}"
        );
        assert!(
            object_false.message.contains("not renameable"),
            "objfalse: {object_false:?}"
        );
        assert_eq!(
            decode_prepare_rename(
                br#"{"jsonrpc":"2.0","id":1,"result":{"defaultBehavior":true}}"#,
                Some(&coords),
                PositionEncoding::Utf16,
            ),
            Ok(None),
            "defaultBehavior true keeps the local fallback"
        );
        let ranged = decode_prepare_rename(
            br#"{"jsonrpc":"2.0","id":1,"result":{"start":{"line":0,"character":0},"end":{"line":0,"character":5}}}"#,
            Some(&coords),
            PositionEncoding::Utf16,
        )
        .expect("range decodes")
        .expect("range converts");
        assert_eq!(ranged.range.start, LineCol::new(0, 0));
        assert_eq!(ranged.range.end, LineCol::new(0, 5));
    }

    #[test]
    fn decode_prepare_rename_null_is_not_renameable() {
        let coords = DocCoords::new("hello world\n");
        let null = decode_prepare_rename(
            br#"{"jsonrpc":"2.0","id":1,"result":null}"#,
            Some(&coords),
            PositionEncoding::Utf16,
        )
        .expect_err("null must be not-renameable (W53-08)");
        assert_eq!(null.code, ErrorCode::Lsp, "{null:?}");
        assert!(null.message.contains("not renameable"), "{null:?}");
        assert_eq!(
            null.detail.as_deref(),
            Some("textDocument/prepareRename returned null")
        );
    }

    #[test]
    fn m3_on_ready_only_touches_primary_docs() {
        let mut recipes = Recipes::empty();
        recipes.upsert(crate::router::Recipe::new("primary", "x", &["rust"]));
        recipes.upsert(crate::router::Recipe::new("other", "y", &["rust"]));
        let router = Arc::new(Router::new(recipes, vec![]));
        let sync = Arc::new(DocumentSync::new(SyncConfig::default()));
        let doc = DocId::new(7);
        sync.did_open(doc, "file:///x.rs", "rust", "abc").unwrap();
        sync.set_server_params(doc, PositionEncoding::Utf8, crate::sync::SyncKind::Full);
        let mut edits = EditList::new();
        edits.push(TextEdit::insert(3, "d"));
        let delta = DocDelta::new(
            doc,
            Revision::ZERO,
            Revision::new(1),
            scode_proto::ChangeOrigin::UserTyping,
            edits,
            4,
        );
        sync.did_change(&delta).unwrap();
        assert_eq!(sync.pending_count(doc), 1);
        let sup_other = Arc::new(ServerSupervisor::new(
            "other",
            crate::router::Recipe::new("other", "y", &["rust"]),
            PathBuf::from("."),
            SupervisorConfig::default(),
            Arc::new(DiagnosticsStore::new()),
            Arc::new(HookSlot::new()),
            Arc::new(|_| None),
        ));
        let mut sups: HashMap<Box<str>, Arc<ServerSupervisor>> = HashMap::new();
        sups.insert(Box::from("other"), sup_other);
        let mut langs: HashMap<DocId, Box<str>> = HashMap::new();
        langs.insert(doc, Box::from("rust"));
        let inner = ClientInner {
            config: ClientConfig::new(PathBuf::from(".")),
            router,
            sync: Arc::clone(&sync),
            supervisors: Mutex::new(sups),
            diagnostics: Arc::new(DiagnosticsStore::new()),
            doc_languages: Mutex::new(langs),
            uri_map: Arc::new(Mutex::new(HashMap::new())),
            live_handles: Mutex::new(HashMap::new()),
            doc_handles: Mutex::new(HashMap::new()),
            policy: PathPolicy::new(vec![PathBuf::from(".")], vec![]),
            runtime: m3_runtime_handle(),
            flush_timer_active: AtomicBool::new(false),
            did_change_seq: AtomicU64::new(0),
            shutting_down: AtomicBool::new(false),
            flush_lock: Mutex::new(()),
            opened_on: Mutex::new(HashMap::new()),
            open_wanted: Mutex::new(HashMap::new()),
            lazy_starting: Mutex::new(HashSet::new()),
            self_weak: Mutex::new(None),
        };
        inner.on_ready("other");
        assert_eq!(
            sync.effective_kind(doc),
            Some(crate::sync::SyncKind::Full),
            "non-primary server ready must not clobber doc params/pending"
        );
        assert_eq!(sync.pending_count(doc), 1);
    }

    /// M1 (W13 MED): the flush-timer sleep must floor overdue
    /// pending at the debounce and back off exponentially on
    /// consecutive no-progress flushes (pre-fix: raw delay
    /// floored at 1 ms spun peek-cloning unflushable pending).
    #[test]
    fn w14_m1_flush_timer_sleep_floors_overdue_and_backs_off() {
        let d = Duration::from_millis(75);
        assert_eq!(
            flush_timer_sleep(d, Some(Duration::ZERO), 0),
            d,
            "overdue pending must sleep a full debounce, not 1 ms"
        );
        assert_eq!(
            flush_timer_sleep(d, Some(Duration::from_millis(10)), 0),
            Duration::from_millis(10),
            "not-yet-due delay must stay exact before any failure"
        );
        assert_eq!(flush_timer_sleep(d, None, 0), d);
        assert_eq!(
            flush_timer_sleep(d, Some(Duration::ZERO), 1),
            Duration::from_millis(150),
            "one failed flush must double the retry sleep"
        );
        assert_eq!(
            flush_timer_sleep(d, Some(Duration::ZERO), 2),
            Duration::from_millis(300)
        );
        assert_eq!(
            flush_timer_sleep(d, Some(Duration::ZERO), 20),
            Duration::from_millis(1200),
            "backoff must cap at 16x debounce"
        );
        assert_eq!(
            flush_timer_sleep(Duration::ZERO, Some(Duration::ZERO), 0),
            Duration::from_millis(1),
            "zero debounce still floors at 1 ms"
        );
    }

    /// M1 (W13 MED): after the 30 s deadline the timer must not
    /// re-arm on any_pending alone without progress; re-arm
    /// comes from did_change (new work) or a later flush that
    /// made progress, plus the on_ready flush kick.
    #[test]
    fn w14_m1_flush_timer_rearm_requires_progress_or_new_work() {
        assert!(
            !flush_timer_should_rearm(false, false, true),
            "unflushable pending with no progress and no new work must not re-arm"
        );
        assert!(flush_timer_should_rearm(true, false, true));
        assert!(flush_timer_should_rearm(false, true, true));
        assert!(!flush_timer_should_rearm(true, true, false));
    }
}
