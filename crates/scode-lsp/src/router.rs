#![forbid(unsafe_code)]

//! Language routing (060 sections 3/8/13): recipes loaded from
//! settings JSON (binary resolution in PATH, "not installed"
//! status, no downloads), languageId -> ordered server ids, first
//! server with the capability, per-server circuit breaker
//! (degraded after 3 timeouts in 60 s), newest-wins coalescing by
//! (kind, doc, position), and the RequestHandle/Pending pair.
//! Bounded queues live in server.rs (512); this module never
//! grows an unbounded registry: the coalescing map is keyed by
//! live requests only and entries leave on finish/cancel.

use parking_lot::Mutex;
use scode_proto::{LineCol, RequestId, Revision, ScodeError, ScodeResult};
use serde::Deserialize;
use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

fn de_raw_json<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value.map(|v| v.to_string()))
}

/// One LSP server recipe (060 section 13 JSON shape).
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct Recipe {
    /// Stable server id.
    pub id: Box<str>,
    /// Display name.
    pub name: Box<str>,
    /// Language ids this server serves, in preference order.
    pub languages: Vec<Box<str>>,
    /// Binary name or path (never invoked through a shell).
    pub command: Box<str>,
    /// Argument vector (no shell interpolation).
    pub args: Vec<Box<str>>,
    /// Extra environment for the child.
    pub env: std::collections::BTreeMap<Box<str>, Box<str>>,
    /// Raw initializationOptions JSON text (parsed internally at
    /// initialize time; serde_json::Value stays out of the API).
    #[serde(deserialize_with = "de_raw_json")]
    pub initialization_options: Option<String>,
    /// LSP trace level (`off`, `messages`, `verbose`), sent via
    /// `$/setTrace` after initialize when set (W68-05).
    #[serde(default)]
    pub trace: Option<Box<str>>,
    /// Per-platform install hints shown when not installed.
    pub install: std::collections::BTreeMap<Box<str>, Box<str>>,
    /// Whether this is the default recipe for its languages.
    pub default: bool,
    /// Disabled by settings.
    pub disabled: bool,
}

impl Default for Recipe {
    fn default() -> Self {
        Self {
            id: Box::from(""),
            name: Box::from(""),
            languages: Vec::new(),
            command: Box::from(""),
            args: Vec::new(),
            env: std::collections::BTreeMap::new(),
            initialization_options: None,
            trace: None,
            install: std::collections::BTreeMap::new(),
            default: false,
            disabled: false,
        }
    }
}

impl Recipe {
    /// Creates a recipe from its parts.
    #[must_use]
    pub fn new(id: &str, command: &str, languages: &[&str]) -> Self {
        Self {
            id: id.into(),
            name: id.into(),
            languages: languages.iter().map(|l| (*l).into()).collect(),
            command: command.into(),
            ..Self::default()
        }
    }
}

/// Installed / not-installed resolution status for one recipe.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecipeStatus {
    /// Binary resolved at this path.
    Installed(PathBuf),
    /// Binary not found on PATH; install hint available.
    NotInstalled,
    /// Disabled in settings.
    Disabled,
}

/// Resolves a command name/path without a shell: explicit paths
/// must exist; bare names are searched in PATH then
/// ~/.cargo/bin. Executability is checked on unix.
#[must_use]
pub fn resolve_binary(command: &str, path_env: Option<&OsString>) -> Option<PathBuf> {
    if command.contains('/') {
        let p = PathBuf::from(command);
        return if is_executable_file(&p) {
            Some(p)
        } else {
            None
        };
    }
    let path_var: OsString = match path_env {
        Some(p) => p.clone(),
        None => match std::env::var_os("PATH") {
            Some(v) => v,
            None => OsString::new(),
        },
    };
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(command);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        for rel in [".cargo/bin", ".local/bin"] {
            let candidate = home.join(rel).join(command);
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
        let local = home.join("bin").join(command);
        if is_executable_file(&local) {
            return Some(local);
        }
    }
    for dir in ["/usr/local/bin", "/opt/homebrew/bin", "/usr/bin"] {
        let candidate = Path::new(dir).join(command);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn is_executable_file(path: &std::path::Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Ordered recipe set: builtins plus settings/user recipes. A
/// user recipe with a builtin id replaces it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Recipes {
    recipes: Vec<Recipe>,
    language_map: std::collections::BTreeMap<Box<str>, Box<str>>,
}

impl Recipes {
    /// Built-in recipes from 060 section 8.
    #[must_use]
    pub fn builtins() -> Self {
        let mut ra = Recipe::new("rust-analyzer", "rust-analyzer", &["rust"]);
        ra.default = true;
        ra.install
            .insert("linux".into(), "rustup component add rust-analyzer".into());
        ra.install
            .insert("macos".into(), "brew install rust-analyzer".into());
        ra.install.insert(
            "windows".into(),
            "rustup component add rust-analyzer".into(),
        );
        let mut ts = Recipe::new(
            "typescript-language-server",
            "typescript-language-server",
            &[
                "typescript",
                "typescriptreact",
                "javascript",
                "javascriptreact",
            ],
        );
        ts.install.insert(
            "linux".into(),
            "npm i -g typescript-language-server typescript".into(),
        );
        let mut py = Recipe::new("pyright-langserver", "pyright-langserver", &["python"]);
        py.install
            .insert("linux".into(), "pip install pyright".into());
        Self {
            recipes: vec![ra, ts, py],
            language_map: std::collections::BTreeMap::new(),
        }
    }

    /// Loads recipes from settings JSON: either a bare array of
    /// recipe objects or an object with a "recipes" array. User
    /// entries replace builtins with the same id.
    pub fn from_json_str(json: &str) -> ScodeResult<Self> {
        let value: serde_json::Value = serde_json::from_str(json).map_err(|e| {
            ScodeError::new(
                scode_proto::ErrorCode::Parse,
                format!("recipe JSON invalid: {e}"),
            )
        })?;
        let arr = value
            .as_array()
            .or_else(|| value.get("recipes").and_then(|v| v.as_array()));
        let Some(arr) = arr else {
            return Err(ScodeError::new(
                scode_proto::ErrorCode::Parse,
                "recipe JSON must be an array or object with recipes array",
            ));
        };
        let mut out = Self::builtins();
        for item in arr {
            let recipe: Recipe = serde_json::from_value(item.clone()).map_err(|e| {
                ScodeError::new(
                    scode_proto::ErrorCode::Parse,
                    format!("recipe entry invalid: {e}"),
                )
            })?;
            out.upsert(recipe);
        }
        Ok(out)
    }

    /// Creates an empty recipe set (tests, custom clients).
    #[must_use]
    pub fn empty() -> Self {
        Self {
            recipes: Vec::new(),
            language_map: std::collections::BTreeMap::new(),
        }
    }

    /// Remaps one language id to a specific server id (W68-05
    /// `lsp.languages.<lang>`). The router consults this before the
    /// recipe language lists.
    pub fn set_language_mapping(&mut self, language: &str, server_id: &str) {
        self.language_map.insert(language.into(), server_id.into());
    }

    /// Clears all language remaps.
    pub fn clear_language_mappings(&mut self) {
        self.language_map.clear();
    }

    /// Explicit language → server mapping, if any.
    #[must_use]
    pub fn language_mapping(&self, language_id: &str) -> Option<&str> {
        self.language_map.get(language_id).map(|id| id.as_ref())
    }

    /// Adds or replaces one recipe by id.
    pub fn upsert(&mut self, recipe: Recipe) {
        if let Some(existing) = self.recipes.iter_mut().find(|r| r.id == recipe.id) {
            *existing = recipe;
        } else {
            self.recipes.push(recipe);
        }
    }

    /// All recipes in registration order.
    #[must_use]
    pub fn all(&self) -> &[Recipe] {
        &self.recipes
    }

    /// Mutable access to all recipes (workspace setting overrides).
    pub fn all_mut(&mut self) -> &mut [Recipe] {
        &mut self.recipes
    }

    /// Recipe by id.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&Recipe> {
        self.recipes.iter().find(|r| r.id.as_ref() == id)
    }

    /// Ordered server ids for a language: default recipe first,
    /// then registration order. Disabled recipes are excluded
    /// when disabled_ids names them.
    #[must_use]
    pub fn servers_for_language(
        &self,
        language_id: &str,
        disabled_ids: &[Box<str>],
    ) -> Vec<Box<str>> {
        if let Some(mapped) = self.language_map.get(language_id) {
            let ok = self.get(mapped).is_some_and(|r| !r.disabled)
                && !disabled_ids.iter().any(|d| d == mapped);
            return if ok { vec![mapped.clone()] } else { Vec::new() };
        }
        let mut matched: Vec<&Recipe> = self
            .recipes
            .iter()
            .filter(|r| {
                !r.disabled
                    && !disabled_ids.iter().any(|d| d.as_ref() == r.id.as_ref())
                    && r.languages.iter().any(|l| l.as_ref() == language_id)
            })
            .collect();
        matched.sort_by_key(|r| if r.default { 0 } else { 1 });
        matched.into_iter().map(|r| r.id.clone()).collect()
    }

    /// Resolution status for one recipe id.
    #[must_use]
    pub fn status_of(&self, id: &str, disabled_ids: &[Box<str>]) -> Option<RecipeStatus> {
        let recipe = self.get(id)?;
        if recipe.disabled || disabled_ids.iter().any(|d| d.as_ref() == id) {
            return Some(RecipeStatus::Disabled);
        }
        match resolve_binary(&recipe.command, None) {
            Some(p) => Some(RecipeStatus::Installed(p)),
            None => Some(RecipeStatus::NotInstalled),
        }
    }
}

/// Per-server circuit breaker: degraded after 3 timeouts within
/// any 60 s window (060 section 9).
#[derive(Debug)]
pub struct CircuitBreaker {
    timeouts: VecDeque<Instant>,
    threshold: usize,
    window: Duration,
}

impl Default for CircuitBreaker {
    fn default() -> Self {
        Self::new()
    }
}

impl CircuitBreaker {
    /// Creates a breaker with the 060 policy (3 in 60 s).
    #[must_use]
    pub fn new() -> Self {
        Self {
            timeouts: VecDeque::new(),
            threshold: 3,
            window: Duration::from_secs(60),
        }
    }

    /// Records one timeout at now; returns whether the breaker is
    /// now degraded. Old entries outside the window are pruned.
    pub fn record_timeout(&mut self, now: Instant) -> bool {
        self.prune(now);
        self.timeouts.push_back(now);
        self.is_degraded(now)
    }

    /// Whether at least threshold timeouts fall in the window
    /// ending at now.
    #[must_use]
    pub fn is_degraded(&mut self, now: Instant) -> bool {
        self.prune(now);
        self.timeouts.len() >= self.threshold
    }

    fn prune(&mut self, now: Instant) {
        while let Some(front) = self.timeouts.front() {
            if now.duration_since(*front) >= self.window {
                self.timeouts.pop_front();
            } else {
                break;
            }
        }
    }

    /// Number of timeouts currently in the window.
    #[must_use]
    pub fn count(&mut self, now: Instant) -> usize {
        self.prune(now);
        self.timeouts.len()
    }
}

struct HandleInner {
    cancelled: AtomicBool,
    cancel_hook: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

/// Cancellation handle for one issued request. cancel() is
/// idempotent, sync, and never blocks: it marks the handle and
/// runs the (non-blocking) hook that sends $/cancelRequest and
/// drops the pending waiter.
#[derive(Clone)]
pub struct RequestHandle {
    id: RequestId,
    wire_id: i64,
    server_id: Box<str>,
    inner: Arc<HandleInner>,
}

impl RequestHandle {
    /// Creates a handle (issued by Router/Client paths, public
    /// for tests wiring their own hooks).
    #[must_use]
    pub fn new(id: RequestId, wire_id: i64, server_id: &str) -> Self {
        Self {
            id,
            wire_id,
            server_id: server_id.into(),
            inner: Arc::new(HandleInner {
                cancelled: AtomicBool::new(false),
                cancel_hook: Mutex::new(None),
            }),
        }
    }

    /// Client-facing request id.
    #[must_use]
    pub const fn id(&self) -> RequestId {
        self.id
    }

    /// Wire (JSON-RPC) id on the server connection.
    #[must_use]
    pub const fn wire_id(&self) -> i64 {
        self.wire_id
    }

    /// Server this request was sent to.
    #[must_use]
    pub fn server_id(&self) -> &str {
        &self.server_id
    }

    /// Whether cancel() has been called.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.inner.cancelled.load(Ordering::SeqCst)
    }

    /// Installs the cancellation hook (send $/cancelRequest).
    pub fn set_cancel_hook(&self, hook: Arc<dyn Fn() + Send + Sync>) {
        *self.inner.cancel_hook.lock() = Some(hook);
    }

    /// Drops the cancellation hook, releasing whatever it
    /// captures (e.g. the server connection Arc, H3) once the
    /// request is resolved.
    pub fn clear_cancel_hook(&self) {
        *self.inner.cancel_hook.lock() = None;
    }

    /// Marks cancelled and notifies. Safe to call repeatedly;
    /// only the first call runs the hook.
    pub fn cancel(&self) {
        if self.inner.cancelled.swap(true, Ordering::SeqCst) {
            return;
        }
        let hook = self.inner.cancel_hook.lock().clone();
        if let Some(hook) = hook {
            hook();
        }
    }
}

/// A pending typed request: handle for cancel() plus the future
/// that resolves (or drops stale/cancelled) its response.
pub struct Pending<T> {
    handle: RequestHandle,
    rx: tokio::sync::oneshot::Receiver<ScodeResult<Vec<u8>>>,
    responded_at: Revision,
    current_rev: Arc<dyn Fn() -> Revision + Send + Sync>,
    doc_closed: Arc<dyn Fn() -> bool + Send + Sync>,
    convert: Arc<dyn Fn(Vec<u8>) -> ScodeResult<T> + Send + Sync>,
    /// Cleanup hooks (coalesce forget, client live-handle
    /// removal, ...), run exactly once on finish OR drop (H3).
    cleanups: Vec<Arc<dyn Fn() + Send + Sync>>,
    /// Set by finish() so Drop does not re-cancel a resolved
    /// wire request.
    finished: bool,
}

impl<T> Pending<T> {
    /// Creates a pending request (Client construction path).
    #[must_use]
    pub(crate) fn new(
        handle: RequestHandle,
        rx: tokio::sync::oneshot::Receiver<ScodeResult<Vec<u8>>>,
        responded_at: Revision,
        current_rev: Arc<dyn Fn() -> Revision + Send + Sync>,
        doc_closed: Arc<dyn Fn() -> bool + Send + Sync>,
        convert: Arc<dyn Fn(Vec<u8>) -> ScodeResult<T> + Send + Sync>,
    ) -> Self {
        Self {
            handle,
            rx,
            responded_at,
            current_rev,
            doc_closed,
            convert,
            cleanups: Vec::new(),
            finished: false,
        }
    }

    /// The cancellation handle (clone it before finish()).
    #[must_use]
    pub fn handle(&self) -> &RequestHandle {
        &self.handle
    }

    /// Adds a cleanup hook run exactly once when this pending
    /// resolves by finish(), by drop, or by its finish future
    /// being dropped (H3; e.g. coalesce forget + live-handle
    /// removal compose here).
    pub fn set_on_forget(&mut self, hook: Arc<dyn Fn() + Send + Sync>) {
        self.cleanups.push(hook);
    }

    /// Waits for the response, enforcing the Apply guard
    /// (responded_at == current revision, not cancelled, doc
    /// still open). Cancelled/stale resolves to E_CANCELLED.
    pub async fn finish(mut self) -> ScodeResult<T> {
        // NOTE: no inner async block moving fields out of self:
        // Pending implements Drop, so fields stay borrowed.
        let handle = self.handle.clone();
        let result: ScodeResult<T> = 'outer: {
            let raw = match (&mut self.rx).await {
                Ok(r) => match r {
                    Ok(v) => v,
                    Err(e) => break 'outer Err(e),
                },
                Err(_) => {
                    if handle.is_cancelled() {
                        break 'outer Err(ScodeError::cancelled());
                    }
                    break 'outer Err(ScodeError::new(
                        scode_proto::ErrorCode::Lsp,
                        "request waiter dropped (connection closed)",
                    ));
                }
            };
            if handle.is_cancelled() {
                break 'outer Err(ScodeError::cancelled());
            }
            let meta = crate::features::ResponseMeta {
                request_id: handle.id(),
                responded_at: self.responded_at,
                client_rev: (self.current_rev)(),
                cancelled: handle.is_cancelled(),
                doc_closed: (self.doc_closed)(),
                inflight: true,
            };
            match crate::features::apply_response(&meta) {
                Ok(()) => (self.convert)(raw),
                Err(e) => Err(e),
            }
        };
        // Resolved: run cleanups exactly once and disarm the
        // Drop cancel (the wire request already answered or was
        // cancelled by the user). Dropping the (now empty)
        // cleanup list in Drop afterwards is a no-op.
        self.finished = true;
        let hooks = std::mem::take(&mut self.cleanups);
        for hook in hooks {
            hook();
        }
        self.handle.clear_cancel_hook();
        result
    }
}

impl<T> Drop for Pending<T> {
    /// Dropping an unresolved Pending (including dropping its
    /// finish future) cancels the wire request and runs the
    /// cleanup hooks exactly once (H3), so handles, queue slots,
    /// and connection Arcs are never retained by a forgotten
    /// pending.
    fn drop(&mut self) {
        let hooks = std::mem::take(&mut self.cleanups);
        for hook in hooks {
            hook();
        }
        if !self.finished {
            self.handle.cancel();
        }
        self.handle.clear_cancel_hook();
    }
}

/// Coalescing key: (kind, uri, position).
pub type CoalesceKey = (Box<str>, Box<str>, LineCol);

struct RouterInner {
    breakers: HashMap<Box<str>, CircuitBreaker>,
    coalesce: HashMap<CoalesceKey, RequestHandle>,
    next_request: u64,
}

/// Language router: recipes, breakers, coalescing registry, and
/// request-id allocation. Actual transport submission is the
/// server handle's job (see client.rs); this struct owns the
/// admission policy shared by all feature calls.
pub struct Router {
    recipes: Recipes,
    disabled_ids: Vec<Box<str>>,
    inner: Mutex<RouterInner>,
}

impl Router {
    /// Creates a router over a recipe set, with settings-disabled
    /// server ids excluded from routing.
    #[must_use]
    pub fn new(recipes: Recipes, disabled_ids: Vec<Box<str>>) -> Self {
        Self {
            recipes,
            disabled_ids,
            inner: Mutex::new(RouterInner {
                breakers: HashMap::new(),
                coalesce: HashMap::new(),
                next_request: 1,
            }),
        }
    }

    /// The recipe set.
    #[must_use]
    pub fn recipes(&self) -> &Recipes {
        &self.recipes
    }

    /// Ordered candidate servers for a language.
    #[must_use]
    pub fn servers_for(&self, language_id: &str) -> Vec<Box<str>> {
        self.recipes
            .servers_for_language(language_id, &self.disabled_ids)
    }

    /// First candidate server declaring a capability name. The
    /// capability check is supplied by the caller (a closure over
    /// cached server capabilities); None means no live candidate.
    #[must_use]
    pub fn first_with_capability(
        &self,
        language_id: &str,
        has_capability: &dyn Fn(&str) -> bool,
    ) -> Option<Box<str>> {
        self.servers_for(language_id)
            .into_iter()
            .find(|id| has_capability(id))
    }

    /// Allocates the next client RequestId (checked; wraps only
    /// after u64 exhaustion, which is unreachable in a session).
    #[must_use]
    pub fn next_request_id(&self) -> RequestId {
        let mut guard = self.inner.lock();
        let id = RequestId::new(guard.next_request);
        // L4: checked increment; resets to 1 only after
        // u64::MAX ids in one session (unreachable).
        guard.next_request = guard.next_request.checked_add(1).unwrap_or(1);
        if guard.next_request == 0 {
            guard.next_request = 1;
        }
        id
    }

    /// Records a request timeout for a server; returns the
    /// degraded state after recording.
    pub fn record_timeout(&self, server_id: &str, now: Instant) -> bool {
        let mut guard = self.inner.lock();
        guard
            .breakers
            .entry(server_id.into())
            .or_default()
            .record_timeout(now)
    }

    /// Whether a server's breaker is currently degraded.
    #[must_use]
    pub fn is_degraded(&self, server_id: &str, now: Instant) -> bool {
        let mut guard = self.inner.lock();
        match guard.breakers.get_mut(server_id) {
            Some(b) => b.is_degraded(now),
            None => false,
        }
    }

    /// Registers a live request for coalescing; returns the
    /// superseded handle (caller cancels it) when the same
    /// (kind, uri, position) was already in flight.
    pub fn register_coalesce(
        &self,
        key: CoalesceKey,
        handle: RequestHandle,
    ) -> Option<RequestHandle> {
        self.inner.lock().coalesce.insert(key, handle)
    }

    /// Removes a coalescing entry when it still points at id.
    pub fn forget_coalesce(&self, key: &CoalesceKey, id: RequestId) {
        let mut guard = self.inner.lock();
        let stale = match guard.coalesce.get(key) {
            Some(h) => h.id() == id,
            None => false,
        };
        if stale {
            guard.coalesce.remove(key);
        }
    }

    /// Number of live coalesced requests.
    #[must_use]
    pub fn coalesce_len(&self) -> usize {
        self.inner.lock().coalesce.len()
    }

    /// Looks up the in-flight handle for a coalescing key.
    #[must_use]
    pub fn coalesce_lookup(&self, key: &CoalesceKey) -> Option<RequestHandle> {
        self.inner.lock().coalesce.get(key).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_routing_order() {
        let r = Router::new(Recipes::builtins(), vec![]);
        assert_eq!(r.servers_for("rust"), vec![Box::from("rust-analyzer")]);
        assert!(
            r.servers_for("typescript")
                .contains(&Box::from("typescript-language-server"))
        );
        assert!(r.servers_for("brainfuck").is_empty());
    }

    #[test]
    fn recipes_from_json_and_status() {
        let json = r#"[{"id":"mock","name":"Mock","languages":["mocklang"],"command":"definitely-not-installed-w5-bin","args":["--x"]}]"#;
        let recipes = Recipes::from_json_str(json).unwrap();
        assert!(recipes.get("mock").is_some());
        assert_eq!(
            recipes.status_of("mock", &[]),
            Some(RecipeStatus::NotInstalled)
        );
        let json2 = r#"{"recipes":[{"id":"rust-analyzer","command":"rust-analyzer","languages":["rust"]}]}"#;
        let recipes2 = Recipes::from_json_str(json2).unwrap();
        assert_eq!(
            recipes2.get("rust-analyzer").unwrap().command.as_ref(),
            "rust-analyzer"
        );
        assert!(Recipes::from_json_str("not json").is_err());
        assert!(Recipes::from_json_str("{}").is_err());
    }

    #[test]
    fn breaker_degrades_after_three_in_window() {
        let mut b = CircuitBreaker::new();
        let t0 = Instant::now();
        assert!(!b.record_timeout(t0));
        assert!(!b.record_timeout(t0));
        assert!(b.record_timeout(t0));
        assert!(b.is_degraded(t0));
        assert!(!b.is_degraded(t0 + Duration::from_secs(61)));
    }

    #[test]
    fn coalesce_supersedes_previous() {
        let r = Router::new(Recipes::empty(), vec![]);
        let key: CoalesceKey = ("completion".into(), "file:///x".into(), LineCol::new(0, 1));
        let h1 = RequestHandle::new(r.next_request_id(), 1, "s");
        let h2 = RequestHandle::new(r.next_request_id(), 2, "s");
        assert!(r.register_coalesce(key.clone(), h1.clone()).is_none());
        let old = r.register_coalesce(key.clone(), h2).unwrap();
        assert_eq!(old.id(), h1.id());
        r.forget_coalesce(&key, old.id());
        // forget with the superseded id must not evict the new one.
        assert!(r.coalesce_lookup(&key).is_some());
        assert_eq!(r.coalesce_len(), 1);
    }

    #[test]
    fn cancel_hook_runs_once() {
        let h = RequestHandle::new(RequestId::new(1), 7, "srv");
        let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let c2 = Arc::clone(&count);
        h.set_cancel_hook(Arc::new(move || {
            c2.fetch_add(1, Ordering::SeqCst);
        }));
        h.cancel();
        h.cancel();
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert!(h.is_cancelled());
    }

    #[test]
    fn h3_pending_drop_runs_cleanup() {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let handle = RequestHandle::new(RequestId::new(1), 1, "s");
        let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let c2 = Arc::clone(&count);
        let mut p: Pending<Vec<u8>> = Pending::new(
            handle,
            rx,
            Revision::ZERO,
            Arc::new(|| Revision::ZERO),
            Arc::new(|| false),
            Arc::new(Ok),
        );
        p.set_on_forget(Arc::new(move || {
            c2.fetch_add(1, Ordering::SeqCst);
        }));
        drop(p);
        drop(tx);
        assert_eq!(
            count.load(Ordering::SeqCst),
            1,
            "Pending drop must run cleanup hooks"
        );
    }
}
