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
    encode_frame, encode_notification, encode_request, parse_message,
};
use parking_lot::Mutex;
use scode_doc::DocCoords;
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, BufReader};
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

/// Typed lifecycle/diagnostic events a supervisor can report to
/// its owner (status polling uses ServerStatus snapshots; this
/// enum names the transitions behind those snapshots).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServerEvent {
    /// Server reached Ready.
    Ready {
        /// Server id.
        server_id: Box<str>,
    },
    /// Server degraded (disconnect/timeout; restart pending).
    Degraded {
        /// Server id.
        server_id: Box<str>,
        /// Human-readable reason category.
        reason: Box<str>,
    },
    /// Server gave up or was stopped for framing abuse.
    Failed {
        /// Server id.
        server_id: Box<str>,
        /// Human-readable reason category.
        reason: Box<str>,
    },
    /// Server stopped cleanly.
    Stopped {
        /// Server id.
        server_id: Box<str>,
    },
    /// Diagnostics published for a URI.
    DiagnosticsUpdated {
        /// Server id.
        server_id: Box<str>,
        /// Document URI.
        uri: Box<str>,
    },
}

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
    /// textDocument/formatting advertised.
    pub formatting: bool,
    /// textDocument/codeAction advertised.
    pub code_action: bool,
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
            formatting: false,
            code_action: false,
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

/// Latest-per-(server, uri) diagnostics store with version
/// filtering. Diagnostics are replaced wholesale per publish,
/// never appended to unboundedly.
#[derive(Default)]
pub struct DiagnosticsStore {
    entries: Mutex<HashMap<DiagKey, DiagEntry>>,
}

type DiagKey = (Box<str>, Box<str>);

struct DiagEntry {
    version: Option<i32>,
    diagnostics: Vec<DiagnosticOut>,
    updated: Instant,
}

impl DiagnosticsStore {
    /// Creates an empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Publishes one batch. Returns false when dropped as stale
    /// (params version older than the last accepted version for
    /// this server+uri).
    pub fn publish(
        &self,
        server_id: &str,
        uri: &str,
        params_version: Option<i32>,
        diagnostics: Vec<DiagnosticOut>,
    ) -> bool {
        let key: DiagKey = (server_id.into(), uri.into());
        let mut guard = self.entries.lock();
        if let (Some(new_v), Some(entry)) = (params_version, guard.get(&key))
            && let Some(old_v) = entry.version
            && new_v < old_v
        {
            return false;
        }
        guard.insert(
            key,
            DiagEntry {
                version: params_version,
                diagnostics,
                updated: Instant::now(),
            },
        );
        true
    }

    /// Merged diagnostics for one uri across servers (severity
    /// order preserved per server; servers visited in id order
    /// for determinism).
    #[must_use]
    pub fn snapshot(&self, uri: &str) -> Vec<DiagnosticOut> {
        let guard = self.entries.lock();
        let mut servers: Vec<&Box<str>> = guard
            .keys()
            .filter(|(_, u)| u.as_ref() == uri)
            .map(|(s, _)| s)
            .collect();
        servers.sort();
        let mut out = Vec::new();
        for server in servers {
            if let Some(entry) = guard.get(&(server.clone(), uri.into())) {
                out.extend(entry.diagnostics.iter().cloned());
            }
        }
        out
    }

    /// Whether any publish (even empty) arrived for this uri.
    #[must_use]
    pub fn has_entry(&self, uri: &str) -> bool {
        self.entries.lock().keys().any(|(_, u)| u.as_ref() == uri)
    }

    /// Last publish instant for a uri across servers.
    #[must_use]
    pub fn last_update(&self, uri: &str) -> Option<Instant> {
        self.entries
            .lock()
            .iter()
            .filter(|((_, u), _)| u.as_ref() == uri)
            .map(|(_, e)| e.updated)
            .max()
    }

    /// Clears one server's diagnostics (restart/crash path).
    pub fn clear_server(&self, server_id: &str) {
        self.entries
            .lock()
            .retain(|key: &DiagKey, _| key.0.as_ref() != server_id);
    }

    /// Clears one document's diagnostics (close path).
    pub fn clear_uri(&self, uri: &str) {
        self.entries
            .lock()
            .retain(|key: &DiagKey, _| key.1.as_ref() != uri);
    }

    /// Number of (server, uri) entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.lock().len()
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

/// Environment allowlist prefixes/names inherited by children.
/// Anything else from the parent environment is dropped; recipe
/// env is added explicitly; secret keys are always stripped.
const ENV_ALLOWLIST: &[&str] = &[
    "PATH",
    "HOME",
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
    ) -> ScodeResult<(
        i64,
        tokio::sync::oneshot::Receiver<ScodeResult<serde_json::Value>>,
    )> {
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
        let _ = self.req_queue.cancel(wire_id);
        self.release();
        self.send_cancel(wire_id);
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
    disconnect_notify: tokio::sync::Notify,
    self_handle: Mutex<Option<Arc<ServerSupervisor>>>,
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
            disconnect_notify: tokio::sync::Notify::new(),
            self_handle: Mutex::new(None),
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
        let mut guard = self.inner.lock();
        guard.state = state;
        guard.detail = detail.into();
    }

    /// Spawns (no shell), initializes, and marks Ready. Safe to
    /// call when already Ready (no-op Ok). Failure leaves the
    /// supervisor Degraded/Failed with detail; the watchdog
    /// (spawn_watchdog) owns retry timing.
    pub async fn start(self: &Arc<Self>) -> ScodeResult<()> {
        {
            let guard = self.inner.lock();
            if guard.state == ServerState::Ready {
                return Ok(());
            }
        }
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
            guard.generation = guard.generation.wrapping_add(1);
        }
        let generation = self.inner.lock().generation;
        let (conn, out_rx) = ServerConn::new(self.config.queue_capacity);
        *self.conn_rx.lock() = Some(out_rx);
        *self.conn.lock() = Some(Arc::clone(&conn));
        *self.child.lock() = Some(child);
        self.spawn_connection(Arc::clone(&conn), generation, stdin, stdout);
        self.spawn_stderr(stderr);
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
                self.disconnect_notify.notify_waiters();
                return Err(e);
            }
        };
        let caps = parse_capabilities(&init_value);
        {
            let mut guard = self.inner.lock();
            guard.caps = caps;
            guard.malformed = 0;
            guard.ready_since = Some(Instant::now());
        }
        let _ = conn.send_notification("initialized", serde_json::json!({}));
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
    pub fn spawn_watchdog(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let this = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                this.disconnect_notify.notified().await;
                if this.stopping.load(Ordering::SeqCst) || this.fatal_stop.load(Ordering::SeqCst) {
                    continue;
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

    fn spawn_stderr(&self, stderr: tokio::process::ChildStderr) {
        // Ring-buffer capture without logging verbatim: lines are
        // sanitised (control chars stripped) and capped.
        let supervisor = self.clone_supervisor_shallow();
        tokio::spawn(async move {
            let mut reader = BufReader::new(stderr);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line).await {
                    Ok(0) => break,
                    Ok(_) => {
                        let sanitized: String = line
                            .trim_end_matches(['\r', '\n'])
                            .chars()
                            .filter(|c| !c.is_control())
                            .take(500)
                            .collect();
                        if let Some(sup) = supervisor.as_ref() {
                            let mut guard = sup.inner.lock();
                            if guard.stderr.len() >= STDERR_RING_LINES {
                                guard.stderr.pop_front();
                            }
                            guard.stderr.push_back(sanitized.into_boxed_str());
                        }
                    }
                    Err(_) => break,
                }
            }
        });
    }

    // Supervisor is used behind Arc by clients; stderr capture
    // needs a second handle. Clients construct the supervisor in
    // an Arc and call start() through it; this helper is replaced
    // there by setting `self_handle` before start (see
    // attach_self). Internal fallback: None keeps the ring empty.
    fn clone_supervisor_shallow(&self) -> Option<Arc<ServerSupervisor>> {
        // SAFETY of logic: ServerSupervisor has no safe self-Arc
        // without the client-supplied Arc. attach_self stores it.
        self.self_handle.lock().clone()
    }

    /// Stores the owning Arc (called by Client right after
    /// construction) so tasks can hold a strong self reference.
    pub fn attach_self(&self, me: Arc<ServerSupervisor>) {
        *self.self_handle.lock() = Some(me);
    }

    fn spawn_connection(
        &self,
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
        // Reader: capped framing + dispatch.
        let sup = self.clone_supervisor_shallow();
        let Some(sup) = sup else {
            return;
        };
        tokio::spawn(async move {
            sup.reader_loop(conn, generation, stdout).await;
        });
    }

    async fn reader_loop(&self, conn: Arc<ServerConn>, generation: u64, stdout: ChildStdout) {
        let mut reader = CappedLspReader::new(BufReader::new(stdout));
        let mut frame_buf: Vec<u8> = Vec::new();
        loop {
            match reader.next_frame().await {
                Ok(Some(())) => {
                    frame_buf.clear();
                    frame_buf.extend_from_slice(reader.body());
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
                    tracing::warn!(server = %self.id, "oversized frame rejected ({claimed} bytes claimed)");
                    if self.register_malformed() {
                        break;
                    }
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
        let uri = params.uri.as_str().to_string();
        let coords = (self.coords_hook)(&uri);
        let enc = self.inner.lock().caps.encoding;
        let converted = convert_diagnostics(&params, coords.as_deref(), enc);
        self.diagnostics
            .publish(&self.id, &uri, params.version, converted);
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

    /// Counts a malformed/oversized frame; on the 11th, stops the
    /// server (fatal) and returns true.
    fn register_malformed(&self) -> bool {
        let stop = {
            let mut guard = self.inner.lock();
            guard.malformed = guard.malformed.saturating_add(1);
            guard.malformed >= MALFORMED_STOP_THRESHOLD
        };
        if stop {
            tracing::warn!(server = %self.id, "stopping server after repeated malformed frames");
            self.fatal_stop.store(true, Ordering::SeqCst);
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
        self.set_state(ServerState::Degraded, "disconnected; restart pending");
        self.hooks.fire_disconnect(&self.id);
        self.disconnect_notify.notify_waiters();
    }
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
            if let Some(ds) = v.get("save") {
                caps.did_save = true;
                caps.did_save_include_text = match ds.get("includeText").and_then(|b| b.as_bool()) {
                    Some(b) => b,
                    None => false,
                };
            }
        }
        None => {}
    }
    let td = sc.get("textDocument");
    let has = |obj: Option<&serde_json::Value>, key: &str| -> bool {
        obj.and_then(|t| t.get(key)).is_some_and(|v| !v.is_null())
    };
    caps.completion = has(td, "completionProvider");
    caps.hover = has(td, "hoverProvider");
    caps.definition = has(td, "definitionProvider")
        || has(td, "declarationProvider")
        || has(td, "typeDefinitionProvider");
    caps.references = has(td, "referencesProvider");
    caps.rename = has(td, "renameProvider");
    caps.formatting = has(td, "documentFormattingProvider");
    caps.code_action = has(td, "codeActionProvider");
    caps
}
