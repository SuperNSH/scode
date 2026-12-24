#![forbid(unsafe_code)]

//! Per-server supervisor (060 section 4) and the in-house MainLoop
//! tasks. One supervisor per (server id, workspace root): spawns
//! WITHOUT a shell (tokio::process::Command, argv only, env minus
//! secret keys, cwd = workspace root), runs initialize with
//! positionEncoding preference UTF-8, caches capabilities,
//! enforces timeouts (init 10 s, request 10 s default, shutdown
//! 2 s then kill), and restarts with backoff 250 ms -> 500 ms ->
//! 1 s -> 2 s -> 4 s, giving up after 5 failures. The runtime is
//! ONE tokio multithread runtime (2 workers, supplied by the
//! caller); stdio reads run on dedicated tasks, never the caller
//! thread (rust-fast-architecture skill).
//!
//! MainLoop shape (fallback for ADR-0004 gates): reader task owns
//! the capped transport; writer task is the single writer draining
//! a bounded 512 channel; ReqQueue is the bounded pending registry
//! with admission counted before enqueue. Malformed frames are
//! logged, counted, and ignored; the 11th stops the server.

use crate::features::{DiagnosticOut, convert_diagnostics};
use crate::positions::PositionEncoding;
use crate::router::Recipe;
use crate::sync::SyncKind;
use crate::transport::{
    CappedLspReader, IncomingMessage, ReqQueue, RpcIdValue, TransportError, encode_cancel,
    encode_frame, encode_notification, encode_notification_typed, encode_request, parse_message,
    parse_response_fast,
};
use parking_lot::Mutex;
use scode_doc::DocCoords;
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tokio::io::BufReader;
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::sync::mpsc;

/// Bounded outgoing queue capacity (requests + notifications).
pub const QUEUE_CAPACITY: usize = 512;
/// Malformed frames tolerated before the server is stopped
/// (the 11th stops it: >10 per 060 section 9).
pub const MALFORMED_STOP_THRESHOLD: u32 = 11;
/// Consecutive failures after which the supervisor gives up.
pub const MAX_RESTART_FAILURES: u32 = 5;
/// Stderr ring buffer capacity in lines.
pub const STDERR_RING_LINES: usize = 100;

/// Supervisor lifecycle state (060 section 4 diagram).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum ServerState {
    /// Not running.
    #[default]
    Stopped,
    /// Process spawned, initialize not yet sent.
    Starting,
    /// Initialize sent, waiting for the result.
    Initializing,
    /// Ready for requests.
    Ready,
    /// Running impaired (timeouts, disconnect pending restart).
    Degraded,
    /// Gave up after repeated failures, or stopped for framing
    /// abuse. Manual restart is the way back.
    Failed,
}

/// restart backoff for attempt index (0-based): base, 2*base,
/// 4*base, ... capped at 16*base (250 ms base gives the 060
/// sequence 250/500/1000/2000/4000 ms).
#[must_use]
pub fn backoff_for(attempt: u32, base: Duration) -> Duration {
    let shift = attempt.min(4);
    let factor = 1u32 << shift;
    let scaled = match base.checked_mul(factor) {
        Some(v) => v,
        None => base,
    };
    let cap = match base.checked_mul(16) {
        Some(v) => v,
        None => Duration::from_secs(4),
    };
    std::cmp::min(scaled, cap)
}

// ServerEvent was removed (L6 dead surface): it was never
// emitted; ServerStatus snapshots + ServerHooks are the
// reporting surface.

/// Cached negotiated server capabilities.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapabilityCache {
    /// Declared text document sync kind.
    pub sync_kind: SyncKind,
    /// Negotiated position encoding.
    pub encoding: PositionEncoding,
    /// Server registers willSave notifications.
    pub will_save: bool,
    /// Server registers didSave notifications.
    pub did_save: bool,
    /// didSave should include full text.
    pub did_save_include_text: bool,
    /// textDocument/completion advertised.
    pub completion: bool,
    /// textDocument/hover advertised.
    pub hover: bool,
    /// textDocument/definition advertised (incl. variants).
    pub definition: bool,
    /// textDocument/references advertised.
    pub references: bool,
    /// textDocument/rename advertised.
    pub rename: bool,
    /// renameProvider.prepareProvider advertised.
    pub prepare_rename: bool,
    /// textDocument/formatting advertised.
    pub formatting: bool,
    /// textDocument/codeAction advertised.
    pub code_action: bool,
    /// workspace/fileOperations willRename advertised.
    pub will_rename_files: bool,
    /// workspace/fileOperations didRename advertised.
    pub did_rename_files: bool,
    /// workspace/fileOperations willDelete advertised.
    pub will_delete_files: bool,
    /// workspace/fileOperations didDelete advertised.
    pub did_delete_files: bool,
    /// workspace/fileOperations didCreate advertised (W15 L2).
    pub did_create_files: bool,
}

impl Default for CapabilityCache {
    fn default() -> Self {
        Self {
            sync_kind: SyncKind::Incremental,
            encoding: PositionEncoding::Utf16,
            will_save: false,
            did_save: false,
            did_save_include_text: false,
            completion: false,
            hover: false,
            definition: false,
            references: false,
            rename: false,
            prepare_rename: false,
            formatting: false,
            code_action: false,
            will_rename_files: false,
            did_rename_files: false,
            will_delete_files: false,
            did_delete_files: false,
            did_create_files: false,
        }
    }
}

/// Typed per-server status snapshot (no UI types).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerStatus {
    /// Server/recipe id.
    pub server_id: Box<str>,
    /// Lifecycle state.
    pub state: ServerState,
    /// Human-readable detail (never raw stderr verbatim by
    /// default; stderr stays in the ring buffer).
    pub detail: Box<str>,
    /// Outstanding (sent but unanswered) requests.
    pub queue_len: usize,
    /// Consecutive failure count.
    pub failures: u32,
}

/// Lifecycle callbacks from a supervisor to its owner (Client).
pub trait ServerHooks: Send + Sync {
    /// Server reached Ready; owner may (re)send didOpen params.
    fn on_ready(&self, server_id: &str);
    /// Server disconnected unexpectedly (restart pending).
    fn on_disconnect(&self, server_id: &str);
}

/// Late-bound hook slot (supervisor created before owner exists).
#[derive(Default)]
pub struct HookSlot {
    inner: Mutex<Option<Arc<dyn ServerHooks>>>,
}

impl HookSlot {
    /// Creates an empty slot.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Installs the hook implementation.
    pub fn set(&self, hooks: Arc<dyn ServerHooks>) {
        *self.inner.lock() = Some(hooks);
    }

    /// Removes the hook implementation (breaks the
    /// supervisor<->owner reference cycle on shutdown, M7).
    pub fn clear(&self) {
        *self.inner.lock() = None;
    }

    fn fire_ready(&self, server_id: &str) {
        let hook = self.inner.lock().clone();
        if let Some(hook) = hook {
            hook.on_ready(server_id);
        }
    }

    fn fire_disconnect(&self, server_id: &str) {
        let hook = self.inner.lock().clone();
        if let Some(hook) = hook {
            hook.on_disconnect(server_id);
        }
    }
}

/// Coordinates lookup by URI (owner-supplied; None = utf-16
/// reading for unmirrored files).
pub type CoordsHook = Arc<dyn Fn(&str) -> Option<Arc<DocCoords>> + Send + Sync>;

/// Sync-version lookup by uri for the diagnostics floor (L2).
pub type VersionHook = Arc<dyn Fn(&str) -> Option<i32> + Send + Sync>;

/// Latest-per-(server, uri) diagnostics store with version
/// filtering. Diagnostics are replaced wholesale per publish,
/// never appended to unboundedly.
#[derive(Default)]
pub struct DiagnosticsStore {
    entries: Mutex<DiagEntries>,
    dropped_ranges: AtomicUsize,
    changed: tokio::sync::Notify,
}

type DiagEntries = HashMap<Box<str>, HashMap<Box<str>, DiagEntry>>;

struct DiagEntry {
    /// Highest params version ever accepted for this
    /// (server, uri). Preserved across unversioned publishes
    /// (L2): a None publish must not reset the stale filter.
    max_version: Option<i32>,
    /// Stored shared (opt #4): snapshots that need only one
    /// server's batch clone the Arc, not every diagnostic.
    diagnostics: Arc<[DiagnosticOut]>,
    /// Accepted-publish count for this (server, uri) (W14).
    generation: u64,
    updated: Instant,
}

impl DiagnosticsStore {
    /// Creates an empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Publishes one batch. Returns false when dropped as stale
    /// (params version older than the highest version ever
    /// accepted for this server+uri; an unversioned publish is
    /// accepted but does not lower that maximum, L2).
    pub fn publish(
        &self,
        server_id: &str,
        uri: &str,
        params_version: Option<i32>,
        diagnostics: Vec<DiagnosticOut>,
    ) -> bool {
        self.publish_with_floor(server_id, uri, params_version, None, diagnostics)
    }

    /// Publishes one batch with an additional floor: a
    /// versioned push older than `floor` (the sync layer's
    /// last-sent server_version for the document) is stale even
    /// when it is the first push ever seen for this uri (L2).
    pub fn publish_with_floor(
        &self,
        server_id: &str,
        uri: &str,
        params_version: Option<i32>,
        floor: Option<i32>,
        diagnostics: Vec<DiagnosticOut>,
    ) -> bool {
        let canonical = crate::sync::canonical_or_verbatim_uri(uri);
        let uri = canonical.as_str();
        let accepted = {
            let mut guard = self.entries.lock();
            let existing = guard
                .get_mut(server_id)
                .and_then(|by_uri| by_uri.get_mut(uri));
            if let Some(entry) = existing {
                if let Some(new_v) = params_version {
                    if entry.max_version.is_some_and(|m| new_v < m) {
                        return false;
                    }
                    if floor.is_some_and(|f| new_v < f) {
                        return false;
                    }
                }
                entry.max_version = match (entry.max_version, params_version) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (Some(a), None) => Some(a),
                    (None, b) => b,
                };
                entry.diagnostics = Arc::from(diagnostics);
                entry.generation = entry.generation.saturating_add(1);
                entry.updated = Instant::now();
                true
            } else {
                if let Some(new_v) = params_version
                    && floor.is_some_and(|f| new_v < f)
                {
                    return false;
                }
                guard.entry(server_id.into()).or_default().insert(
                    uri.into(),
                    DiagEntry {
                        max_version: params_version,
                        diagnostics: Arc::from(diagnostics),
                        generation: 1,
                        updated: Instant::now(),
                    },
                );
                true
            }
        };
        if accepted {
            self.changed.notify_waiters();
        }
        accepted
    }

    /// Counts diagnostics dropped for unconvertible ranges
    /// (M1 drop-with-count).
    pub(crate) fn add_dropped_ranges(&self, n: usize) {
        self.dropped_ranges.fetch_add(n, Ordering::SeqCst);
    }

    /// Total diagnostics dropped for unconvertible ranges.
    #[must_use]
    pub fn dropped_range_count(&self) -> usize {
        self.dropped_ranges.load(Ordering::SeqCst)
    }

    /// Shared merged snapshot (opt #4): with a single server's
    /// entry this clones one Arc, not every DiagnosticOut.
    #[must_use]
    pub fn snapshot_shared(&self, uri: &str) -> Arc<[DiagnosticOut]> {
        let canonical = crate::sync::canonical_or_verbatim_uri(uri);
        let uri = canonical.as_str();
        let guard = self.entries.lock();
        let mut servers: Vec<&Box<str>> = guard
            .keys()
            .filter(|server| {
                guard
                    .get(*server)
                    .is_some_and(|by_uri| by_uri.contains_key(uri))
            })
            .collect();
        servers.sort();
        if servers.len() == 1
            && let Some(only) = servers.first()
            && let Some(entry) = guard.get(*only).and_then(|by_uri| by_uri.get(uri))
        {
            return Arc::clone(&entry.diagnostics);
        }
        let mut out = Vec::new();
        for server in &servers {
            if let Some(entry) = guard.get(*server).and_then(|by_uri| by_uri.get(uri)) {
                out.extend(entry.diagnostics.iter().cloned());
            }
        }
        Arc::from(out)
    }

    /// Merged diagnostics for one uri across servers (severity
    /// order preserved per server; servers visited in id order
    /// for determinism).
    #[must_use]
    pub fn snapshot(&self, uri: &str) -> Vec<DiagnosticOut> {
        let canonical = crate::sync::canonical_or_verbatim_uri(uri);
        let uri = canonical.as_str();
        let guard = self.entries.lock();
        let mut servers: Vec<&Box<str>> = guard
            .keys()
            .filter(|server| {
                guard
                    .get(*server)
                    .is_some_and(|by_uri| by_uri.contains_key(uri))
            })
            .collect();
        servers.sort();
        let mut out = Vec::new();
        for server in servers {
            if let Some(entry) = guard.get(server).and_then(|by_uri| by_uri.get(uri)) {
                out.extend(entry.diagnostics.iter().cloned());
            }
        }
        out
    }

    /// Whether any publish (even empty) arrived for this uri.
    #[must_use]
    pub fn has_entry(&self, uri: &str) -> bool {
        let canonical = crate::sync::canonical_or_verbatim_uri(uri);
        let uri = canonical.as_str();
        self.entries
            .lock()
            .values()
            .any(|by_uri| by_uri.contains_key(uri))
    }

    /// Last publish instant for a uri across servers.
    #[must_use]
    pub fn last_update(&self, uri: &str) -> Option<Instant> {
        let canonical = crate::sync::canonical_or_verbatim_uri(uri);
        let uri = canonical.as_str();
        self.entries
            .lock()
            .values()
            .filter_map(|by_uri| by_uri.get(uri))
            .map(|e| e.updated)
            .max()
    }

    /// Per-(server, uri) generation (W14 task 2): bumped by one
    /// on every accepted publish for that pair, including
    /// byte-identical republishes; 0 when nothing was ever
    /// accepted. Rejected (stale) publishes never bump it.
    #[must_use]
    pub fn generation(&self, server_id: &str, uri: &str) -> u64 {
        if let Some(generation) = self
            .entries
            .lock()
            .get(server_id)
            .and_then(|by_uri| by_uri.get(uri))
            .map(|e| e.generation)
        {
            return generation;
        }
        let canonical = crate::sync::canonical_or_verbatim_uri(uri);
        if canonical == uri {
            return 0;
        }
        self.entries
            .lock()
            .get(server_id)
            .and_then(|by_uri| by_uri.get(canonical.as_str()))
            .map_or(0, |e| e.generation)
    }

    pub(crate) fn change_waiter(
        &self,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
        let mut waiter = Box::pin(self.changed.notified());
        let _ = waiter.as_mut().enable();
        waiter
    }

    /// Merged generation for one uri across servers: the
    /// saturating sum of the per-server generations, so any
    /// accepted publish for the uri (from any server) strictly
    /// increases it while entries live. 0 when no server has
    /// published for the uri (or all entries were cleared).
    #[must_use]
    pub fn uri_generation(&self, uri: &str) -> u64 {
        let canonical = crate::sync::canonical_or_verbatim_uri(uri);
        let uri = canonical.as_str();
        self.entries
            .lock()
            .values()
            .filter_map(|by_uri| by_uri.get(uri))
            .fold(0u64, |acc, e| acc.saturating_add(e.generation))
    }
    /// Clears one server's diagnostics (restart/crash path).
    pub fn clear_server(&self, server_id: &str) {
        let removed = self.entries.lock().remove(server_id).is_some();
        if removed {
            self.changed.notify_waiters();
        }
    }

    /// Clears one document's diagnostics (close path).
    pub fn clear_uri(&self, uri: &str) {
        let canonical = crate::sync::canonical_or_verbatim_uri(uri);
        let uri = canonical.as_str();
        let mut removed = false;
        self.entries.lock().retain(|_, by_uri| {
            if by_uri.remove(uri).is_some() {
                removed = true;
            }
            !by_uri.is_empty()
        });
        if removed {
            self.changed.notify_waiters();
        }
    }

    /// Number of (server, uri) entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.lock().values().map(HashMap::len).sum()
    }

    /// Whether the store is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Supervisor tunables (060 section 4 timeouts).
#[derive(Clone, Debug)]
pub struct SupervisorConfig {
    /// initialize request timeout.
    pub init_timeout: Duration,
    /// Default request timeout (per-feature overrides at call sites).
    pub request_timeout: Duration,
    /// Grace period after shutdown request before kill.
    pub shutdown_timeout: Duration,
    /// Restart backoff base (see backoff_for).
    pub backoff_base: Duration,
    /// Uptime after which the failure counter resets (a server
    /// that crashes immediately on didOpen never reaches it, so
    /// crash loops accumulate to the give-up threshold).
    pub stable_after: Duration,
    /// Env keys stripped from the child environment even when
    /// allowlisted or set by the recipe.
    pub secret_env_keys: Vec<Box<str>>,
    /// Outgoing queue capacity.
    pub queue_capacity: usize,
}

impl Default for SupervisorConfig {
    fn default() -> Self {
        Self {
            init_timeout: Duration::from_secs(10),
            request_timeout: Duration::from_secs(10),
            shutdown_timeout: Duration::from_secs(2),
            backoff_base: Duration::from_millis(250),
            stable_after: Duration::from_secs(10),
            secret_env_keys: Vec::new(),
            queue_capacity: QUEUE_CAPACITY,
        }
    }
}

/// Environment allowlist: exact variable names inherited by
/// children (not prefixes, L6). Anything else from the parent
/// environment is dropped; recipe env is added explicitly;
/// secret keys are always stripped.
const ENV_ALLOWLIST: &[&str] = &[
    "PATH",
    "HOME",
    "RUSTUP_HOME",
    "CARGO_HOME",
    "SSL_CERT_FILE",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "USER",
    "LOGNAME",
    "SystemRoot",
    "TEMP",
    "TMP",
    "TMPDIR",
    "RUST_LOG",
    "TERM",
];

fn is_secret_key(key: &str, secret_keys: &[Box<str>]) -> bool {
    secret_keys.iter().any(|s| s.eq_ignore_ascii_case(key))
}

/// Builds the child environment: allowlisted parent vars minus
/// secrets, plus recipe env minus secrets.
pub fn filtered_env(
    recipe_env: &BTreeMap<Box<str>, Box<str>>,
    secret_keys: &[Box<str>],
    base: impl Iterator<Item = (String, String)>,
) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for (key, value) in base {
        if !ENV_ALLOWLIST.contains(&key.as_str()) {
            continue;
        }
        if is_secret_key(&key, secret_keys) {
            continue;
        }
        out.push((key, value));
    }
    for (key, value) in recipe_env {
        if is_secret_key(key, secret_keys) {
            continue;
        }
        let mut found = false;
        for entry in out.iter_mut() {
            if entry.0.as_str() == key.as_ref() {
                entry.1 = value.to_string();
                found = true;
                break;
            }
        }
        if !found {
            out.push((key.to_string(), value.to_string()));
        }
    }
    out
}

struct SupervisorInner {
    state: ServerState,
    detail: Box<str>,
    failures: u32,
    malformed: u32,
    generation: u64,
    caps: CapabilityCache,
    stderr: VecDeque<Box<str>>,
    pid: Option<u32>,
    ready_since: Option<Instant>,
}

/// One live server connection: bounded writer channel plus the
/// pending-request registry. Admission (outstanding < capacity)
/// is counted BEFORE enqueue, so the queue can never exceed the
/// bound even while the writer is blocked on a slow consumer.
pub struct ServerConn {
    out_tx: mpsc::Sender<Vec<u8>>,
    req_queue: Arc<ReqQueue>,
    outstanding: AtomicUsize,
    capacity: usize,
}

impl ServerConn {
    fn new(capacity: usize) -> (Arc<Self>, mpsc::Receiver<Vec<u8>>) {
        let (tx, rx) = mpsc::channel(capacity.max(1));
        (
            Arc::new(Self {
                out_tx: tx,
                req_queue: Arc::new(ReqQueue::new()),
                outstanding: AtomicUsize::new(0),
                capacity: capacity.max(1),
            }),
            rx,
        )
    }

    /// Outstanding request count (queue length for budgets/tests).
    #[must_use]
    pub fn queue_len(&self) -> usize {
        self.outstanding.load(Ordering::SeqCst).min(self.capacity)
    }

    fn try_admit(&self) -> bool {
        let mut current = self.outstanding.load(Ordering::SeqCst);
        loop {
            if current >= self.capacity {
                return false;
            }
            match self.outstanding.compare_exchange_weak(
                current,
                current + 1,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => return true,
                Err(actual) => current = actual,
            }
        }
    }

    fn release(&self) {
        let mut current = self.outstanding.load(Ordering::SeqCst);
        loop {
            if current == 0 {
                return;
            }
            match self.outstanding.compare_exchange_weak(
                current,
                current - 1,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => return,
                Err(actual) => current = actual,
            }
        }
    }

    fn reset_outstanding(&self) {
        self.outstanding.store(0, Ordering::SeqCst);
    }

    /// Registers and enqueues one request. Queue-full is a
    /// retryable E_LSP and registers nothing.
    pub(crate) fn send_request(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> ScodeResult<(i64, tokio::sync::oneshot::Receiver<ScodeResult<Vec<u8>>>)> {
        if !self.try_admit() {
            return Err(ScodeError::new(
                ErrorCode::Lsp,
                format!(
                    "{method}: request queue full ({} outstanding)",
                    self.capacity
                ),
            )
            .with_retryable(true));
        }
        let (wire_id, rx) = match self.req_queue.register() {
            Ok(v) => v,
            Err(e) => {
                self.release();
                return Err(e);
            }
        };
        let payload = encode_request(wire_id, method, params);
        let mut framed = Vec::with_capacity(payload.len().saturating_add(32));
        encode_frame(&payload, &mut framed);
        if self.out_tx.try_send(framed).is_err() {
            self.req_queue.cancel(wire_id);
            self.release();
            return Err(
                ScodeError::new(ErrorCode::Lsp, format!("{method}: outgoing queue full"))
                    .with_retryable(true),
            );
        }
        Ok((wire_id, rx))
    }

    /// Enqueues one notification frame. Queue-full is E_LSP;
    /// callers decide drop-vs-retry per message kind.
    pub(crate) fn send_notification(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> ScodeResult<()> {
        let payload = encode_notification(method, params);
        let mut framed = Vec::with_capacity(payload.len().saturating_add(32));
        encode_frame(&payload, &mut framed);
        self.out_tx.try_send(framed).map_err(|_| {
            ScodeError::new(ErrorCode::Lsp, format!("{method}: outgoing queue full"))
                .with_retryable(true)
        })
    }

    pub(crate) fn send_notification_typed<T: serde::Serialize>(
        &self,
        method: &str,
        params: &T,
    ) -> ScodeResult<()> {
        let payload = encode_notification_typed(method, params);
        let mut framed = Vec::with_capacity(payload.len().saturating_add(32));
        encode_frame(&payload, &mut framed);
        self.out_tx.try_send(framed).map_err(|_| {
            ScodeError::new(ErrorCode::Lsp, format!("{method}: outgoing queue full"))
                .with_retryable(true)
        })
    }

    /// Sends $/cancelRequest for a wire id (best effort).
    pub(crate) fn send_cancel(&self, wire_id: i64) {
        let payload = encode_cancel(wire_id);
        let mut framed = Vec::with_capacity(payload.len().saturating_add(32));
        encode_frame(&payload, &mut framed);
        let _ = self.out_tx.try_send(framed);
    }

    pub(crate) fn queue(&self) -> &Arc<ReqQueue> {
        &self.req_queue
    }

    /// Cancels a wire request and releases its admission slot
    /// exactly once (queue removal makes the reader's later
    /// completion a no-op).
    pub(crate) fn cancel_wire(&self, wire_id: i64) {
        // L1: release only when the queue entry actually existed;
        // a racing reader completion already released the slot,
        // and a second cancel must not release someone else's.
        if self.req_queue.cancel(wire_id) {
            self.release();
            self.send_cancel(wire_id);
        }
    }
}

/// Per-server supervisor. See module docs for lifecycle.
pub struct ServerSupervisor {
    id: Box<str>,
    recipe: Recipe,
    workspace_root: PathBuf,
    config: SupervisorConfig,
    inner: Mutex<SupervisorInner>,
    child: Mutex<Option<Child>>,
    conn: Mutex<Option<Arc<ServerConn>>>,
    diagnostics: Arc<DiagnosticsStore>,
    hooks: Arc<HookSlot>,
    coords_hook: CoordsHook,
    stopping: AtomicBool,
    fatal_stop: AtomicBool,
    /// Serializes start() calls (F3): concurrent starters wait
    /// here instead of double-spawning, and a failing starter's
    /// kill_child can only ever reap its own child. Waiters
    /// recheck Ready after acquiring the lock.
    start_lock: tokio::sync::Mutex<()>,
    disconnect_notify: tokio::sync::Notify,
    /// Set by signal_disconnect before notifying (M4): the
    /// watchdog checks this flag + state on every wakeup, so a
    /// signal issued before the watchdog first polls is not lost.
    disconnect_pending: AtomicBool,
    /// Sync-version lookup by uri for the diagnostics floor
    /// (L2); installed by the client via set_version_hook.
    version_hook: Mutex<Option<VersionHook>>,
    conn_rx: Mutex<Option<mpsc::Receiver<Vec<u8>>>>,
}

impl ServerSupervisor {
    /// Creates a supervisor (does not spawn; call start()).
    #[must_use]
    pub fn new(
        id: &str,
        recipe: Recipe,
        workspace_root: PathBuf,
        config: SupervisorConfig,
        diagnostics: Arc<DiagnosticsStore>,
        hooks: Arc<HookSlot>,
        coords_hook: CoordsHook,
    ) -> Self {
        Self {
            id: id.into(),
            recipe,
            workspace_root,
            config,
            inner: Mutex::new(SupervisorInner {
                state: ServerState::Stopped,
                detail: Box::from("stopped"),
                failures: 0,
                malformed: 0,
                generation: 0,
                caps: CapabilityCache::default(),
                stderr: VecDeque::new(),
                pid: None,
                ready_since: None,
            }),
            child: Mutex::new(None),
            conn: Mutex::new(None),
            diagnostics,
            hooks,
            coords_hook,
            stopping: AtomicBool::new(false),
            fatal_stop: AtomicBool::new(false),
            start_lock: tokio::sync::Mutex::new(()),
            disconnect_notify: tokio::sync::Notify::new(),
            disconnect_pending: AtomicBool::new(false),
            version_hook: Mutex::new(None),
            conn_rx: Mutex::new(None),
        }
    }

    /// Server id.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Current status snapshot.
    #[must_use]
    pub fn status(&self) -> ServerStatus {
        let guard = self.inner.lock();
        let queue_len = self.conn.lock().as_ref().map_or(0, |c| c.queue_len());
        ServerStatus {
            server_id: self.id.clone(),
            state: guard.state,
            detail: guard.detail.clone(),
            queue_len,
            failures: guard.failures,
        }
    }

    /// Cached capabilities (valid after Ready).
    #[must_use]
    pub fn capabilities(&self) -> CapabilityCache {
        self.inner.lock().caps.clone()
    }

    /// Stderr ring buffer snapshot (explicit details-sheet API;
    /// never logged verbatim by default).
    #[must_use]
    pub fn stderr_snapshot(&self) -> Vec<Box<str>> {
        self.inner.lock().stderr.iter().cloned().collect()
    }

    /// Current connection, when running.
    #[must_use]
    pub fn connection(&self) -> Option<Arc<ServerConn>> {
        self.conn.lock().clone()
    }

    /// Request timeout from config (feature overrides go through
    /// client-level timeouts around Pending::finish).
    #[must_use]
    pub fn request_timeout(&self) -> Duration {
        self.config.request_timeout
    }

    fn set_state(&self, state: ServerState, detail: &str) {
        {
            let mut guard = self.inner.lock();
            guard.state = state;
            guard.detail = detail.into();
        }
        match state {
            ServerState::Degraded => self.signal_disconnect(),
            ServerState::Failed => self.disconnect_notify.notify_waiters(),
            _ => {}
        }
    }

    /// Spawns (no shell), initializes, and marks Ready. Safe to
    /// call when already Ready (no-op Ok). Failure leaves the
    /// supervisor Degraded/Failed with detail; the watchdog
    /// (spawn_watchdog) owns retry timing.
    pub async fn start(self: &Arc<Self>) -> ScodeResult<()> {
        // F3: serialize starters. The first caller spawns and
        // initializes; concurrent callers wait and then recheck
        // Ready below (no-op Ok) instead of spawning a second
        // child whose healthy connection the first caller's
        // failure path would kill.
        let _start_guard = self.start_lock.lock().await;
        // M5: start already owns an Arc<Self> and passes clones
        // of it directly to reader/writer/stderr tasks, so no
        // caller-side attach step is needed (or consulted).
        let was_failed = {
            let guard = self.inner.lock();
            if guard.state == ServerState::Ready {
                return Ok(());
            }
            guard.state == ServerState::Failed
        };
        self.stopping.store(false, Ordering::SeqCst);
        self.fatal_stop.store(false, Ordering::SeqCst);
        let Some(resolved) = crate::router::resolve_binary(&self.recipe.command, None) else {
            self.set_state(ServerState::Failed, "server binary not installed");
            return Err(ScodeError::new(
                ErrorCode::NotFound,
                format!(
                    "server `{}` binary `{}` not found on PATH",
                    self.id, self.recipe.command
                ),
            ));
        };
        self.set_state(ServerState::Starting, "spawning");
        let env = filtered_env(
            &self.recipe.env,
            &self.config.secret_env_keys,
            std::env::vars(),
        );
        let mut command = tokio::process::Command::new(&resolved);
        command
            .args(self.recipe.args.iter().map(|a| a.as_ref()))
            .env_clear()
            .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .current_dir(&self.workspace_root)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        let mut child = command.spawn().map_err(|e| {
            self.set_state(ServerState::Degraded, "spawn failed");
            ScodeError::from(e)
        })?;
        let pid = child.id();
        let stdin = match child.stdin.take() {
            Some(s) => s,
            None => {
                self.set_state(ServerState::Degraded, "no stdin pipe");
                return Err(ScodeError::internal("child stdin pipe missing"));
            }
        };
        let stdout = match child.stdout.take() {
            Some(s) => s,
            None => {
                self.set_state(ServerState::Degraded, "no stdout pipe");
                return Err(ScodeError::internal("child stdout pipe missing"));
            }
        };
        let stderr = match child.stderr.take() {
            Some(s) => s,
            None => {
                self.set_state(ServerState::Degraded, "no stderr pipe");
                return Err(ScodeError::internal("child stderr pipe missing"));
            }
        };
        {
            let mut guard = self.inner.lock();
            guard.pid = pid;
            // L4: checked increment; resets to 1 only after
            // u64::MAX generations (unreachable), never wraps to
            // alias a live generation 0.
            guard.generation = guard.generation.checked_add(1).unwrap_or(1);
        }
        let generation = self.inner.lock().generation;
        let (conn, out_rx) = ServerConn::new(self.config.queue_capacity);
        *self.conn_rx.lock() = Some(out_rx);
        *self.conn.lock() = Some(Arc::clone(&conn));
        *self.child.lock() = Some(child);
        self.spawn_connection(
            Arc::clone(self),
            Arc::clone(&conn),
            generation,
            stdin,
            stdout,
        );
        ServerSupervisor::spawn_stderr(Arc::clone(self), stderr);
        self.set_state(ServerState::Initializing, "initializing");
        // initialize params (060 section 4)
        let root_uri = crate::features::path_to_file_uri(&self.workspace_root);
        let mut params = serde_json::json!({
            "processId": null,
            "rootUri": root_uri,
            "capabilities": {
                "textDocument": {
                    "synchronization": { "dynamicRegistration": false, "incremental": true, "didSave": true },
                    "completion": { "completionItem": { "snippetSupport": true } },
                    "hover": { "contentFormat": ["markdown", "plaintext"] },
                    "definition": { "linkSupport": true },
                    "references": {},
                    "rename": { "prepareSupport": true },
                    "formatting": { "options": { "tabSize": 4, "insertSpaces": true } },
                    "codeAction": { "codeActionLiteralSupport": { "codeActionKind": { "valueSet": ["quickfix", "source"] } }, "dataSupport": false },
                    "publishDiagnostics": { "versionSupport": true }
                },
                "workspace": {
                    "workspaceFolders": true,
                    "configuration": false,
                    "fileOperations": { "dynamicRegistration": false, "didCreate": true, "willRename": true, "didRename": true, "willDelete": true, "didDelete": true },
                    "applyEdit": false,
                    "symbol": { "dynamicRegistration": false }
                },
                "general": {
                    "positionEncodings": ["utf-8", "utf-16"],
                    "regularExpressions": { "engine": "ECMAScript", "version": "ES2020" },
                    "markdown": { "parser": "marked", "version": "1.1.0" }
                }
            },
            "clientInfo": { "name": "scode-lsp", "version": env!("CARGO_PKG_VERSION") },
            "workspaceFolders": [{ "uri": root_uri, "name": "workspace" }],
            "initializationOptions": serde_json::Value::Null
        });
        if let Some(raw) = &self.recipe.initialization_options
            && let Ok(parsed) = serde_json::from_str::<serde_json::Value>(raw)
            && let Some(obj) = params.as_object_mut()
        {
            obj.insert("initializationOptions".to_string(), parsed);
        }
        let init_result = async {
            let (_wire, rx) = conn.send_request("initialize", params)?;
            match tokio::time::timeout(self.config.init_timeout, rx).await {
                Ok(Ok(result)) => result,
                Ok(Err(_closed)) => Err(ScodeError::new(
                    ErrorCode::Lsp,
                    "server closed during initialize",
                )),
                Err(_) => Err(ScodeError::new(
                    ErrorCode::LspTimeout,
                    format!("initialize timed out after {:?}", self.config.init_timeout),
                )
                .with_source(self.id.as_ref())),
            }
        }
        .await;
        let init_value = match init_result {
            Ok(v) => v,
            Err(e) => {
                self.kill_child();
                self.set_state(ServerState::Degraded, "initialize failed");
                return Err(e);
            }
        };
        #[derive(serde::Deserialize)]
        struct InitEnvelope {
            result: Option<serde_json::Value>,
        }
        let init_value: serde_json::Value = serde_json::from_slice::<InitEnvelope>(&init_value)
            .ok()
            .and_then(|envelope| envelope.result)
            .unwrap_or(serde_json::Value::Null);
        let caps = parse_capabilities(&init_value);
        {
            let mut guard = self.inner.lock();
            guard.caps = caps;
            guard.malformed = 0;
            // M4: a manual restart that reaches Ready after the
            // supervisor gave up (Failed) starts with a clean
            // consecutive-failure counter. Plain watchdog restarts
            // deliberately do NOT reset here (crash-on-didOpen
            // loops must still accumulate to give-up; the counter
            // resets on a stable run in handle_disconnect).
            if was_failed {
                guard.failures = 0;
            }
            guard.ready_since = Some(Instant::now());
            self.disconnect_pending.store(false, Ordering::SeqCst);
        }
        let _ = conn.send_notification("initialized", serde_json::json!({}));
        if let Some(trace) = &self.recipe.trace {
            let _ = conn
                .send_notification("$/setTrace", serde_json::json!({ "value": trace.as_ref() }));
        }
        self.set_state(ServerState::Ready, "ready");
        self.hooks.fire_ready(&self.id);
        Ok(())
    }

    /// Graceful shutdown: shutdown request (2 s), exit
    /// notification, wait, then kill. Idempotent-ish: safe on a
    /// stopped server.
    pub async fn shutdown(&self) -> ScodeResult<()> {
        self.stopping.store(true, Ordering::SeqCst);
        self.fatal_stop.store(true, Ordering::SeqCst);
        self.disconnect_notify.notify_waiters();
        let conn = self.conn.lock().clone();
        if let Some(conn) = conn {
            if let Ok((_wire, rx)) = conn.send_request("shutdown", serde_json::Value::Null) {
                let _ = tokio::time::timeout(self.config.shutdown_timeout, rx).await;
            }
            let _ = conn.send_notification("exit", serde_json::Value::Null);
        }
        let child_opt = self.child.lock().take();
        if let Some(mut child) = child_opt {
            let waited = tokio::time::timeout(self.config.shutdown_timeout, child.wait()).await;
            if waited.is_err() {
                let _ = child.kill().await;
                let _ = child.wait().await;
            }
        }
        if let Some(conn) = self.conn.lock().take() {
            conn.queue().clear_all(ScodeError::cancelled());
            conn.reset_outstanding();
        }
        {
            let mut guard = self.inner.lock();
            guard.state = ServerState::Stopped;
            guard.detail = "stopped".into();
            guard.pid = None;
        }
        // F5: owner hooks are deliberately NOT cleared here.
        // shutdown() is a restartable stop (Client::restart_server
        // and lazy ensure_started respawn), and a restarted
        // supervisor must fire on_ready so the owner reopens its
        // documents. The supervisor<->owner cycle (M7) is broken
        // by the Client Drop path, which calls clear_hooks()
        // explicitly before spawning shutdowns.
        self.disconnect_notify.notify_waiters();
        Ok(())
    }

    fn kill_child(&self) {
        if let Some(mut child) = self.child.lock().take() {
            // start_kill is sync and best-effort; the child is
            // reaped by drop/kill_on_drop.
            let _ = child.start_kill();
        }
    }

    /// Spawns the restart watchdog: on unexpected disconnect,
    /// backoff then start(); after MAX_RESTART_FAILURES
    /// consecutive failures the server is Failed (gave up) until
    /// a manual start. Returns the task handle.
    /// Records a disconnect signal (flag first, then notify)
    /// so the watchdog can never miss it (M4).
    fn signal_disconnect(&self) {
        self.disconnect_pending.store(true, Ordering::SeqCst);
        self.disconnect_notify.notify_one();
    }

    /// State-checking wait for the next disconnect (M4): returns
    /// true when a disconnect is pending, false when stopping
    /// (watchdog should exit, M7). Registers with the notify
    /// first (`enable`), then re-checks the flag, the stop flags
    /// and Degraded state, so a signal fired before this task
    /// ever polled (or between the check and the registration)
    /// is still observed, and the task then parks with no poll.
    async fn wait_for_disconnect(this: &Arc<Self>) -> bool {
        loop {
            if this.stopping.load(Ordering::SeqCst) || this.fatal_stop.load(Ordering::SeqCst) {
                return false;
            }
            if this.disconnect_pending.swap(false, Ordering::SeqCst) {
                return true;
            }
            if this.inner.lock().state == ServerState::Degraded {
                this.disconnect_pending.store(false, Ordering::SeqCst);
                return true;
            }
            let notified = this.disconnect_notify.notified();
            tokio::pin!(notified);
            let _ = notified.as_mut().enable();
            if this.stopping.load(Ordering::SeqCst) || this.fatal_stop.load(Ordering::SeqCst) {
                return false;
            }
            if this.disconnect_pending.swap(false, Ordering::SeqCst) {
                return true;
            }
            if this.inner.lock().state == ServerState::Degraded {
                this.disconnect_pending.store(false, Ordering::SeqCst);
                return true;
            }
            notified.await;
        }
    }

    /// Installs the sync-version lookup used as the diagnostics
    /// floor (L2): uri -> server_version last sent, if mirrored.
    pub fn set_version_hook(&self, hook: VersionHook) {
        *self.version_hook.lock() = Some(hook);
    }

    /// Drops the owner hooks (shutdown/drop path, M7).
    pub(crate) fn clear_hooks(&self) {
        self.hooks.clear();
    }

    /// Spawns the restart watchdog: on unexpected disconnect,
    /// backoff then start(); after MAX_RESTART_FAILURES
    /// consecutive failures the server is Failed (gave up) until
    /// a manual start. Returns the task handle. The task exits
    /// when the supervisor is shut down (M7).
    pub fn spawn_watchdog(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let this = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                if !Self::wait_for_disconnect(&this).await {
                    break;
                }
                // One restart episode for this disconnect.
                loop {
                    if this.stopping.load(Ordering::SeqCst)
                        || this.fatal_stop.load(Ordering::SeqCst)
                    {
                        break;
                    }
                    let failures = this.inner.lock().failures;
                    if failures >= MAX_RESTART_FAILURES {
                        this.set_state(ServerState::Failed, "gave up after repeated failures");
                        this.diagnostics.clear_server(&this.id);
                        break;
                    }
                    let delay = backoff_for(failures.saturating_sub(1), this.config.backoff_base);
                    tokio::time::sleep(delay).await;
                    if this.stopping.load(Ordering::SeqCst)
                        || this.fatal_stop.load(Ordering::SeqCst)
                    {
                        break;
                    }
                    match this.start().await {
                        Ok(()) => break,
                        Err(_) => {
                            let mut guard = this.inner.lock();
                            guard.failures = guard.failures.saturating_add(1);
                            if guard.failures >= MAX_RESTART_FAILURES {
                                guard.state = ServerState::Failed;
                                guard.detail = "gave up after repeated failures".into();
                            }
                        }
                    }
                }
            }
        })
    }

    fn spawn_stderr(supervisor: Arc<Self>, stderr: tokio::process::ChildStderr) {
        // Ring-buffer capture without logging verbatim: lines are
        // sanitised (control chars stripped) and capped. Reads
        // are bounded (H4): an endless stderr line is consumed
        // in discarded chunks, never materialised whole.
        tokio::spawn(async move {
            let mut reader = BufReader::new(stderr);
            let mut line: Vec<u8> = Vec::new();
            loop {
                match crate::transport::read_line_bounded(&mut reader, &mut line, 8192).await {
                    Ok((0, _)) => break,
                    Ok(_) => {
                        let text = String::from_utf8_lossy(&line);
                        let sanitized: String = text
                            .trim_end_matches(['\r', '\n'])
                            .chars()
                            .filter(|c| !c.is_control())
                            .take(500)
                            .collect();
                        let mut guard = supervisor.inner.lock();
                        if guard.stderr.len() >= STDERR_RING_LINES {
                            guard.stderr.pop_front();
                        }
                        guard.stderr.push_back(sanitized.into_boxed_str());
                    }
                    Err(_) => break,
                }
            }
        });
    }

    /// Legacy no-op (M5): start() receives an `Arc<Self>` and
    /// hands clones to its tasks directly, so no caller-side
    /// attach step is required for reader/stderr tasks to run.
    /// Kept for source compatibility with existing callers.
    pub fn attach_self(&self, _me: Arc<ServerSupervisor>) {}

    fn spawn_connection(
        &self,
        sup: Arc<Self>,
        conn: Arc<ServerConn>,
        generation: u64,
        stdin: ChildStdin,
        stdout: ChildStdout,
    ) {
        // Writer: single owner of the fd, drains bounded channel.
        {
            let mut writer = stdin;
            let mut rx = {
                // Receiver was moved into a field at conn creation;
                // recover via a take slot pattern below.
                match self.conn_rx.lock().take() {
                    Some(r) => r,
                    None => mpsc::channel(1).1,
                }
            };
            tokio::spawn(async move {
                use tokio::io::AsyncWriteExt;
                while let Some(frame) = rx.recv().await {
                    if writer.write_all(&frame).await.is_err() {
                        break;
                    }
                    if writer.flush().await.is_err() {
                        break;
                    }
                }
            });
        }
        // Reader: capped framing + dispatch. The supervisor Arc
        // comes from start() itself (M5), never from an optional
        // attach_self slot, so the reader always spawns.
        tokio::spawn(async move {
            sup.reader_loop(conn, generation, stdout).await;
        });
    }

    async fn reader_loop(&self, conn: Arc<ServerConn>, generation: u64, stdout: ChildStdout) {
        let mut reader = CappedLspReader::new(BufReader::new(stdout));
        let mut frame_buf: Vec<u8> = Vec::new();
        loop {
            match reader.next_frame_with_body(&mut frame_buf).await {
                Ok(Some(())) => {
                    // Opt #1: publishDiagnostics takes the typed
                    // direct decode (one parse into
                    // PublishDiagnosticsParams), gated by a cheap
                    // method-substring scan (memchr via windows).
                    // Anything else, and any typed-parse failure,
                    // falls through to the generic Value path
                    // unchanged (malformed counting preserved).
                    let is_diag = looks_like_publish_diagnostics(&frame_buf);
                    if is_diag
                        && let Ok(Some(params)) =
                            crate::features::parse_publish_diagnostics_envelope(&frame_buf)
                    {
                        self.handle_diagnostics_typed(params);
                        continue;
                    }
                    if let Some((wire_id, result)) = parse_response_fast(&frame_buf) {
                        if conn.queue().complete(wire_id, result) {
                            conn.release();
                        }
                        continue;
                    }
                    match parse_message(&frame_buf) {
                        Ok(msg) => match msg {
                            IncomingMessage::Response { wire_id, result } => {
                                if conn.queue().complete(wire_id, result) {
                                    conn.release();
                                }
                            }
                            IncomingMessage::Notification { method, params } => {
                                if method == "textDocument/publishDiagnostics" {
                                    self.handle_diagnostics(&frame_buf, params);
                                }
                                // Other notifications: newest-wins
                                // latest-state semantics mean dropping
                                // is safe; we do not retain them.
                            }
                            IncomingMessage::Request {
                                wire_id, method, ..
                            } => {
                                self.reply_to_server_request(&conn, &wire_id, &method);
                            }
                        },
                        Err(TransportError::Malformed(msg)) => {
                            tracing::warn!(server = %self.id, "malformed LSP frame ignored: {msg}");
                            if self.register_malformed() {
                                break;
                            }
                        }
                        Err(other) => {
                            tracing::warn!(server = %self.id, "frame error ignored: {other}");
                            if self.register_malformed() {
                                break;
                            }
                        }
                    }
                }
                Ok(None) => {
                    self.handle_disconnect(&conn, generation, "server stdout EOF");
                    break;
                }
                Err(TransportError::OversizedFrame { claimed }) => {
                    // why: the claimed body is never read, so the stream is desynchronised and only a restart recovers.
                    self.handle_disconnect(
                        &conn,
                        generation,
                        &format!("oversized frame rejected ({claimed} bytes claimed)"),
                    );
                    break;
                }
                Err(TransportError::Malformed(msg)) => {
                    tracing::warn!(server = %self.id, "malformed frame ignored: {msg}");
                    if self.register_malformed() {
                        break;
                    }
                }
                Err(TransportError::Io(msg)) => {
                    self.handle_disconnect(&conn, generation, &format!("transport error: {msg}"));
                    break;
                }
            }
        }
    }

    fn handle_diagnostics(&self, _frame_buf: &[u8], params: Option<serde_json::Value>) {
        let Some(v) = params else { return };
        let Ok(params) = serde_json::from_value::<lsp_types::PublishDiagnosticsParams>(v) else {
            return;
        };
        self.handle_diagnostics_typed(params);
    }

    fn handle_diagnostics_typed(&self, params: lsp_types::PublishDiagnosticsParams) {
        let uri = params.uri.as_str().to_string();
        let coords = (self.coords_hook)(&uri);
        let enc = self.inner.lock().caps.encoding;
        let total = params.diagnostics.len();
        let version = params.version;
        let converted = convert_diagnostics(params, coords.as_deref(), enc);
        // M1 drop-with-count: diagnostics whose ranges could not
        // be converted for a mirrored doc were dropped inside
        // convert_diagnostics; record how many.
        let dropped = total.saturating_sub(converted.len());
        if dropped > 0 {
            self.diagnostics.add_dropped_ranges(dropped);
            tracing::warn!(server = %self.id, uri = %uri, dropped, "dropped diagnostics with unconvertible ranges");
        }
        // L2: floor the accepted version at the sync layer's
        // last-sent server_version for this uri (when mirrored).
        let floor = self.version_hook.lock().clone().and_then(|hook| hook(&uri));
        self.diagnostics
            .publish_with_floor(&self.id, &uri, version, floor, converted);
    }

    fn reply_to_server_request(&self, conn: &Arc<ServerConn>, wire_id: &RpcIdValue, method: &str) {
        let is_progress = method == "window/workDoneProgress/create";
        let value = match wire_id {
            RpcIdValue::Number(n) => {
                if is_progress {
                    serde_json::json!({"jsonrpc":"2.0","id":n,"result":null})
                } else {
                    serde_json::json!({"jsonrpc":"2.0","id":n,"error":{"code":-32601,"message":"method not supported by client"}})
                }
            }
            RpcIdValue::Text(s) => {
                if is_progress {
                    serde_json::json!({"jsonrpc":"2.0","id":s,"result":null})
                } else {
                    serde_json::json!({"jsonrpc":"2.0","id":s,"error":{"code":-32601,"message":"method not supported by client"}})
                }
            }
        };
        if let Ok(payload) = serde_json::to_vec(&value) {
            let mut framed = Vec::with_capacity(payload.len().saturating_add(32));
            encode_frame(&payload, &mut framed);
            let _ = conn.out_tx.try_send(framed);
        }
    }

    /// Counts a malformed frame; on the 11th, stops the server
    /// (fatal) and returns true.
    fn register_malformed(&self) -> bool {
        let stop = {
            let mut guard = self.inner.lock();
            guard.malformed = guard.malformed.saturating_add(1);
            guard.malformed >= MALFORMED_STOP_THRESHOLD
        };
        if stop {
            tracing::warn!(server = %self.id, "stopping server after repeated malformed frames");
            self.fatal_stop.store(true, Ordering::SeqCst);
            self.disconnect_notify.notify_waiters();
            self.set_state(ServerState::Failed, "stopped: repeated malformed frames");
            self.kill_child();
            if let Some(conn) = self.conn.lock().take() {
                conn.queue().clear_all(ScodeError::new(
                    ErrorCode::Lsp,
                    "server stopped after repeated malformed frames",
                ));
                conn.reset_outstanding();
            }
            self.diagnostics.clear_server(&self.id);
        }
        stop
    }

    fn handle_disconnect(&self, conn: &Arc<ServerConn>, generation: u64, _reason: &str) {
        let current = self.inner.lock().generation;
        if current != generation {
            return;
        }
        conn.queue()
            .clear_all(ScodeError::new(ErrorCode::Lsp, "server disconnected"));
        conn.reset_outstanding();
        if self.stopping.load(Ordering::SeqCst) || self.fatal_stop.load(Ordering::SeqCst) {
            return;
        }
        self.diagnostics.clear_server(&self.id);
        {
            let mut guard = self.inner.lock();
            let stable = match guard.ready_since {
                Some(since) => since.elapsed() >= self.config.stable_after,
                None => false,
            };
            if stable {
                guard.failures = 0;
            }
            guard.failures = guard.failures.saturating_add(1);
            guard.ready_since = None;
        }
        // Preserve document versions: sync state untouched; the
        // watchdog restarts and on_ready reopens docs.
        self.hooks.fire_disconnect(&self.id);
        self.set_state(ServerState::Degraded, "disconnected; restart pending");
    }
}

/// Opt #4: cheap publishDiagnostics gate. The typed fast path
/// is only an optimization, so the substring scan is bounded
/// to the frame head (JSON-RPC notifications carry "method"
/// within the first bytes); anything not found there falls
/// through to the generic parse, which handles
/// publishDiagnostics identically. This replaces an
/// O(n x needle) windows scan over up to 64 MiB frames.
fn looks_like_publish_diagnostics(frame: &[u8]) -> bool {
    const NEEDLE: &[u8] = b"textDocument/publishDiagnostics";
    let head = &frame[..frame.len().min(256)];
    if head.len() < NEEDLE.len() {
        return false;
    }
    head.windows(NEEDLE.len()).any(|w| w == NEEDLE)
}

fn parse_capabilities(value: &serde_json::Value) -> CapabilityCache {
    let mut caps = CapabilityCache::default();
    // ReqQueue completes waiters with the bare result value (the
    // JSON-RPC envelope is stripped in transport), so the
    // capabilities object lives directly under `value`.
    let result = match value.get("capabilities") {
        Some(_) => value,
        None => match value.get("result") {
            Some(r) => r,
            None => value,
        },
    };
    let Some(sc) = result.get("capabilities") else {
        return caps;
    };
    if let Some(enc) = sc.get("positionEncoding").and_then(|v| v.as_str()) {
        caps.encoding = if enc == "utf-8" {
            PositionEncoding::Utf8
        } else {
            PositionEncoding::Utf16
        };
    }
    match sc.get("textDocumentSync") {
        Some(serde_json::Value::Number(n)) => {
            if let Some(v) = n.as_i64() {
                caps.sync_kind = SyncKind::from_lsp_value(match i32::try_from(v) {
                    Ok(n) => n,
                    Err(_) => 2,
                });
            }
        }
        Some(v) => {
            if let Some(kind) = v.get("change").and_then(|c| c.as_i64()) {
                caps.sync_kind = SyncKind::from_lsp_value(match i32::try_from(kind) {
                    Ok(n) => n,
                    Err(_) => 2,
                });
            }
            caps.will_save = match v.get("willSave").and_then(|b| b.as_bool()) {
                Some(b) => b,
                None => false,
            };
            // M2: save is bool | {includeText?: bool}. false
            // means no didSave; true means didSave without text;
            // an object means didSave with optional text.
            match v.get("save") {
                Some(serde_json::Value::Bool(b)) => {
                    caps.did_save = *b;
                    caps.did_save_include_text = false;
                }
                Some(ds) if !ds.is_null() => {
                    caps.did_save = true;
                    caps.did_save_include_text =
                        match ds.get("includeText").and_then(|b| b.as_bool()) {
                            Some(b) => b,
                            None => false,
                        };
                }
                _ => {}
            }
        }
        None => {}
    }
    let td = sc.get("textDocument");
    // M2: a provider advertised as `false` (or null) is absent;
    // true | object counts as present. Providers live at the
    // capabilities top level in real servers (rust-analyzer);
    // the textDocument sub-object is accepted as a fallback
    // shape for nonstandard servers.
    let has = |key: &str| -> bool {
        let present = |obj: Option<&serde_json::Value>| {
            obj.and_then(|t| t.get(key))
                .is_some_and(|v| !v.is_null() && v.as_bool() != Some(false))
        };
        present(Some(sc)) || present(td)
    };
    caps.completion = has("completionProvider");
    caps.hover = has("hoverProvider");
    caps.definition =
        has("definitionProvider") || has("declarationProvider") || has("typeDefinitionProvider");
    caps.references = has("referencesProvider");
    caps.rename = has("renameProvider");
    let prepare_on = |obj: Option<&serde_json::Value>| {
        obj.and_then(|t| t.get("renameProvider"))
            .and_then(|r| r.get("prepareProvider"))
            .and_then(|v| v.as_bool())
            == Some(true)
    };
    caps.prepare_rename = prepare_on(Some(sc)) || prepare_on(td);
    caps.formatting = has("documentFormattingProvider");
    caps.code_action = has("codeActionProvider");
    // W13 file operations: capabilities.workspace.fileOperations.*
    // (true or object both count as advertised; false/null absent).
    let fo_present = |key: &str| -> bool {
        sc.get("workspace")
            .and_then(|w| w.get("fileOperations"))
            .and_then(|f| f.get(key))
            .is_some_and(|v| !v.is_null() && v.as_bool() != Some(false))
    };
    caps.will_rename_files = fo_present("willRename");
    caps.did_rename_files = fo_present("didRename");
    caps.will_delete_files = fo_present("willDelete");
    caps.did_delete_files = fo_present("didDelete");
    caps.did_create_files = fo_present("didCreate");
    caps
}

#[cfg(test)]
mod tests {
    use super::*;
    use scode_proto::{LineCol, LineColRange};

    fn diag(msg: &str) -> DiagnosticOut {
        DiagnosticOut {
            range: LineColRange::new_unchecked_ordered(LineCol::new(0, 0), LineCol::new(0, 1)),
            severity: 1,
            message: msg.into(),
            source: None,
            code: None,
            tags: Vec::new(),
            related: Vec::new(),
        }
    }

    #[tokio::test]
    async fn m4_watchdog_wakes_even_if_signal_precedes_polling() {
        let cfg = SupervisorConfig {
            backoff_base: Duration::from_millis(5),
            ..SupervisorConfig::default()
        };
        let recipe =
            crate::router::Recipe::new("missing", "definitely-not-installed-w8-bin", &["rust"]);
        let sup = Arc::new(ServerSupervisor::new(
            "missing",
            recipe,
            PathBuf::from("."),
            cfg,
            Arc::new(DiagnosticsStore::new()),
            Arc::new(HookSlot::new()),
            Arc::new(|_| None),
        ));
        // Simulate a disconnect already processed before the
        // watchdog task ever polls: state Degraded + notify_waiters
        // with no waiter registered (the lost-wakeup shape).
        {
            let mut guard = sup.inner.lock();
            guard.state = ServerState::Degraded;
            guard.detail = "disconnected; restart pending".into();
        }
        sup.disconnect_notify.notify_waiters();
        let _handle = sup.spawn_watchdog();
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let st = sup.status();
            if st.failures >= 1 {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "watchdog lost wakeup: status={st:?}"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[test]
    fn l2_unversioned_publish_does_not_reset_version_filter() {
        let store = DiagnosticsStore::new();
        assert!(store.publish("s", "file:///x", Some(5), vec![diag("v5")]));
        assert!(store.publish("s", "file:///x", None, vec![diag("unversioned")]));
        let accepted = store.publish("s", "file:///x", Some(3), vec![diag("stale-v3")]);
        assert!(
            !accepted,
            "v3 after v5+unversioned must be dropped as stale"
        );
        let snap = store.snapshot("file:///x");
        assert_eq!(snap.len(), 1);
        assert_eq!(snap[0].message.as_ref(), "unversioned");
    }

    #[test]
    fn w14_generation_bumps_on_every_accepted_publish() {
        let store = DiagnosticsStore::new();
        assert_eq!(store.generation("s", "file:///x"), 0);
        assert_eq!(store.uri_generation("file:///x"), 0);
        assert!(store.publish("s", "file:///x", Some(1), vec![diag("same")]));
        assert_eq!(store.generation("s", "file:///x"), 1);
        // Byte-identical republish still bumps (W14 task 2).
        assert!(store.publish("s", "file:///x", Some(2), vec![diag("same")]));
        assert_eq!(store.generation("s", "file:///x"), 2);
        // A second server has its own generation; uri sum moves.
        assert!(store.publish("t", "file:///x", None, vec![diag("other")]));
        assert_eq!(store.generation("t", "file:///x"), 1);
        assert_eq!(store.uri_generation("file:///x"), 3);
        // Rejected stale publishes never bump.
        assert!(!store.publish("s", "file:///x", Some(1), vec![diag("stale")]));
        assert_eq!(store.generation("s", "file:///x"), 2);
        assert_eq!(store.uri_generation("file:///x"), 3);
    }

    #[test]
    fn l1_cancel_wire_releases_exactly_once() {
        let (conn, _rx) = ServerConn::new(512);
        let (id1, _r1) = conn.send_request("m", serde_json::json!(null)).unwrap();
        let (id2, _r2) = conn.send_request("m", serde_json::json!(null)).unwrap();
        conn.cancel_wire(id1);
        conn.cancel_wire(id1);
        assert_eq!(
            conn.queue_len(),
            1,
            "second cancel must not release id2's slot"
        );
        assert!(conn.queue().complete(
            id2,
            Ok(br#"{"jsonrpc":"2.0","id":2,"result":null}"#.to_vec())
        ));
        conn.release();
        assert_eq!(conn.queue_len(), 0);
    }

    #[test]
    fn m2_parse_capabilities_false_means_absent() {
        let v = serde_json::json!({"capabilities": {
            "textDocumentSync": {"change": 2, "save": false, "willSave": false},
            "textDocument": {"hoverProvider": false, "completionProvider": {}, "definitionProvider": true}
        }});
        let caps = parse_capabilities(&v);
        assert!(!caps.did_save, "save:false must not register didSave");
        assert!(!caps.hover, "hoverProvider:false must not count as present");
        assert!(caps.completion);
        assert!(caps.definition);
        let v2 = serde_json::json!({"capabilities": {
            "textDocumentSync": {"change": 2, "save": true}
        }});
        let caps2 = parse_capabilities(&v2);
        assert!(caps2.did_save);
        assert!(!caps2.did_save_include_text);
    }

    #[test]
    fn l6_filtered_env_includes_toolchain_vars() {
        let base = vec![
            ("RUSTUP_HOME".to_string(), "/r".to_string()),
            ("CARGO_HOME".to_string(), "/c".to_string()),
            ("SSL_CERT_FILE".to_string(), "/s".to_string()),
            ("PATH".to_string(), "/p".to_string()),
            ("SOME_SECRET".to_string(), "no".to_string()),
        ];
        let out = filtered_env(&BTreeMap::new(), &[], base.into_iter());
        let keys: Vec<&str> = out.iter().map(|(k, _)| k.as_str()).collect();
        assert!(keys.contains(&"RUSTUP_HOME"), "keys: {keys:?}");
        assert!(keys.contains(&"CARGO_HOME"), "keys: {keys:?}");
        assert!(keys.contains(&"SSL_CERT_FILE"), "keys: {keys:?}");
        assert!(keys.contains(&"PATH"));
        assert!(!keys.contains(&"SOME_SECRET"));
    }

    #[test]
    fn opt4_publish_diagnostics_gate_scans_frame_head_only() {
        let early = br#"{"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{}}"#;
        assert!(looks_like_publish_diagnostics(early));
        let mut late = vec![b'x'; 300];
        late.extend_from_slice(b"textDocument/publishDiagnostics");
        assert!(
            !looks_like_publish_diagnostics(&late),
            "needle past the head window must miss the fast gate (generic parse still handles it)"
        );
        assert!(!looks_like_publish_diagnostics(b"{}"));
        assert!(!looks_like_publish_diagnostics(b""));
    }
}
