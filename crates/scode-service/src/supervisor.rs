//! `ProcessSupervisor`: spawns C3 services, matches replies to waiters, cancels by generation,
//! quarantines on fault and keeps zero threads while idle.
//!
//! Rules adapted from the reference repos (`THIRD_PARTY_NOTICES.md`):
//! * **Never replay** a request (VeloFiles `ext/plugin-process/src/pool.rs:216`): a timed-out or
//!   crashed request is answered with exactly one structured error per waiter.
//! * **Sticky quarantine** (darkline `crates/plugins/src/instance.rs:51-57`): a faulted service
//!   key stays quarantined until [`Supervisor::release_quarantine`].
//! * **Stale replies never reach a waiter** (§5.2): `reply.generation != generation` is dropped on the reader
//!   thread before delivery.
//!
//! Threads: one blocked reader per active service and one timer thread while anything is active
//! or a timer is pending; both exit when the last service is reaped. Orphan prevention is
//! socket EOF + own process group + `killpg`; `PR_SET_PDEATHSIG` is deliberately not used
//! (`why:` it fires when the creating thread exits, not the process).
//!
//! The reader polls `{socket, wake pipe}` so it never depends on EOF alone: a grandchild that
//! left the process group (`setsid`) and inherited fd 1 keeps the socket open, so `close()` and
//! `Drop` write to the wake pipe and the supervisor reaps the child itself with `try_wait` in a
//! bounded loop (`kill_grace`, `killpg`, 5 s more, `killpg`). A `setsid` grandchild itself cannot
//! be killed this way; the sandbox denies `setsid` for sandboxed services.
//!
//! Process groups a service reports (`{"notice":"pgid","pgid":N}`, e.g. the agent CLI of
//! the ACP panel spawned in its own group) are killed wherever the service's own group is, so
//! none outlives a `SIGKILL` of the service either; `pgid_clear` retires one. Only a group led
//! by a descendant of the service is taken ([`Service::track_group`]).

use std::collections::HashMap;
use std::ffi::OsString;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
#[cfg(feature = "mock")]
use std::sync::atomic::AtomicU8;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex, MutexGuard};
use rustix::event::{PollFd, PollFlags, poll};
use rustix::pipe::{PipeFlags, pipe_with};
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use serde_json::{Value, json};

use crate::cgroup::{MemoryScope, PROBE_TIMEOUT};
use crate::ipc::{
    Channel, Delivered, Frame, Limits, Notice, Op, PixelSource, Received, Reply, Request,
    as_notice, verify_shm_fd,
};
use crate::locator::{BundledRoot, DataDir, ServiceId, ServiceLocator};
use crate::sandbox::SandboxPolicy;

/// Default grace between close and `killpg`.
pub const DEFAULT_KILL_GRACE: Duration = Duration::from_millis(250);
/// Default hidden-tab shutdown delay.
pub const DEFAULT_HIDDEN_SHUTDOWN: Duration = Duration::from_secs(30);
/// Default per-request wall deadline.
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Bound on reaping after `kill_grace` and the first `killpg`: `close()` returns within
/// `kill_grace + REAP_GRACE` whatever the service or its grandchildren do.
pub const REAP_GRACE: Duration = Duration::from_secs(5);
/// Process-wide numbering of scope unit names: `systemd-run --unit` refuses a name in use.
static UNIT_SEQ: AtomicU64 = AtomicU64::new(0);
const REAP_TICK: Duration = Duration::from_millis(10);
const REAP_TICK_FINE: Duration = Duration::from_millis(1);
const REAP_FINE_WINDOW: Duration = Duration::from_millis(20);

/// Supervisor configuration.
#[derive(Clone, Debug)]
pub struct SupervisorConfig {
    /// Directory of bundled `<id>` executables.
    pub services_dir: PathBuf,
    /// User data dir for downloaded `<id>/<ver>/` bundles.
    pub data_dir: PathBuf,
    /// Sandbox policy handed to services that apply one.
    pub sandbox: SandboxPolicy,
    /// Default per-request wall deadline; expiry kills the process group.
    pub request_timeout: Duration,
    /// Grace between close and `killpg`.
    pub kill_grace: Duration,
    /// Hidden → stopped delay.
    pub hidden_shutdown: Duration,
    /// Memory limit per service in bytes, applied through a systemd user scope
    /// (`MemoryMax`); `None`: `memtag`-only. Unavailable on the box: reported in
    /// [`SupervisorStats::memory_limit`], never a refused spawn.
    pub memory_limit: Option<u64>,
}

impl Default for SupervisorConfig {
    fn default() -> Self {
        Self {
            services_dir: PathBuf::from("services"),
            data_dir: PathBuf::from("data"),
            sandbox: SandboxPolicy::default(),
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            kill_grace: DEFAULT_KILL_GRACE,
            hidden_shutdown: DEFAULT_HIDDEN_SHUTDOWN,
            memory_limit: None,
        }
    }
}

/// Identity of the document fd a service was spawned with (`st_dev`, `st_ino`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DocIdentity {
    /// Device of the fd.
    pub dev: u64,
    /// Inode of the fd.
    pub ino: u64,
}

/// What a service was spawned for: the document fd, or an explicit identity.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Subject {
    /// The document fd (`st_dev`, `st_ino`).
    Document(DocIdentity),
    /// An explicit, stable identity ([`Launch::identity`]).
    Named(String),
}

impl std::fmt::Display for Subject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Document(doc) => write!(f, "{}:{}", doc.dev, doc.ino),
            Self::Named(name) => f.write_str(name),
        }
    }
}

/// Quarantine key: one service type per subject (document, or explicit identity).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ServiceKey {
    /// Service type.
    pub id: ServiceId,
    /// What the service serves.
    pub subject: Subject,
}

impl std::fmt::Display for ServiceKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.id, self.subject)
    }
}

/// Everything `spawn` needs. The child never receives a path: only the fd and argv.
#[derive(Debug)]
pub struct Launch {
    /// Document fd, opened `O_RDONLY | O_NOFOLLOW` by the caller.
    pub doc: OwnedFd,
    /// Service argv.
    pub args: Vec<OsString>,
    /// Extra environment (the environment is cleared first).
    pub env: Vec<(OsString, OsString)>,
    /// Prepend `--sandbox <policy json>` so the service self-sandboxes before byte 0.
    /// Fail closed: on by default; only [`Launch::new_unsandboxed`] or an explicit
    /// `launch.sandbox = false` opts out (services whose own contract is to run unsandboxed,
    /// e.g. process-driving panel services, and tests of unsandboxed behaviour).
    pub sandbox: bool,
    /// Stable identity of what the service serves (e.g. a package hash), replacing the
    /// document fd's `dev:ino` in the quarantine key and the one-process-per-key check.
    /// Set it whenever the document fd is created per spawn (a fresh memfd has a fresh
    /// inode, so a fault would never stick and two processes for the same thing could run).
    pub identity: Option<String>,
}

impl Launch {
    /// Launch with a document fd and argv; no environment, **sandboxed**.
    pub fn new(doc: OwnedFd, args: Vec<OsString>) -> Self {
        Self {
            doc,
            args,
            env: Vec::new(),
            sandbox: true,
            identity: None,
        }
    }

    /// [`Self::new`] with an explicit [`Launch::identity`] for the quarantine key.
    pub fn with_identity(doc: OwnedFd, args: Vec<OsString>, identity: impl Into<String>) -> Self {
        Self {
            identity: Some(identity.into()),
            ..Self::new(doc, args)
        }
    }

    /// [`Self::new`] for a service that must run without the sandbox flag (explicit opt-out;
    /// never the default).
    pub fn new_unsandboxed(doc: OwnedFd, args: Vec<OsString>) -> Self {
        Self {
            sandbox: false,
            ..Self::new(doc, args)
        }
    }
}

/// Lifecycle state of one service process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServiceState {
    /// Running and visible.
    Active,
    /// Hidden; the shutdown timer is armed.
    Hidden,
    /// Faulted; the key is quarantined until explicit release.
    Quarantined {
        /// Why.
        reason: String,
    },
    /// Closed (closing or reaped).
    Closed,
}

/// Outcome of the memory limit setup at [`Supervisor::new`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MemoryLimitStatus {
    /// Every service runs in a systemd user scope with `MemoryMax`; the string describes it.
    Applied(String),
    /// No user manager (or no `systemd-run`) on this box; the string says why; services rely
    /// on `memtag` only.
    MemtagOnly(String),
    /// Not configured.
    Disabled,
}

/// Snapshot of supervisor counters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SupervisorStats {
    /// Active (not yet reaped) services.
    pub active: usize,
    /// Whether the timer thread exists.
    pub reaper_alive: bool,
    /// Reader + timer threads alive.
    pub threads_alive: usize,
    /// Replies dropped because `reply.generation != generation`.
    pub stale_dropped: u64,
    /// Keys currently quarantined.
    pub quarantined: Vec<String>,
    /// Total services spawned.
    pub spawned_total: u64,
    /// Memory limit outcome.
    pub memory_limit: MemoryLimitStatus,
}

/// Handle to one spawned service.
#[derive(Clone)]
pub struct ServiceHandle {
    inner: Arc<Inner>,
    service: Arc<Service>,
}

impl std::fmt::Debug for ServiceHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServiceHandle")
            .field("key", &self.service.key)
            .field("pid", &self.service.pid)
            .field("generation", &self.generation())
            .field("state", &self.state())
            .finish()
    }
}

impl ServiceHandle {
    /// Quarantine key.
    #[must_use]
    pub fn key(&self) -> &ServiceKey {
        &self.service.key
    }

    /// Pid of the service process (kept after close).
    #[must_use]
    pub fn pid(&self) -> i32 {
        self.service.pid
    }

    /// Current generation.
    #[must_use]
    pub fn generation(&self) -> u32 {
        self.service.generation.load(Ordering::Acquire)
    }

    /// Advances the generation: waiters of older generations are released with `E_CANCELLED`,
    /// their replies are dropped as stale by the reader thread, and a best-effort
    /// `cancel { gen }` request for the superseded generation is written to the service
    /// (ARCHITECTURE §5.2 invariant 3). The write never blocks: it is dropped when another
    /// write is in progress or the socket is full, so the caller returns as soon as the
    /// waiters are released. A synchronous service answers a delivered cancel after its
    /// current request with a reply nobody waits for; a concurrent service unwinds the stale
    /// work. Only a broken socket (a write error other than "no room") faults the service.
    pub fn bump_gen(&self) -> u32 {
        let next = self.service.bump_gen();
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let request = Request::new(id, next, Op::Cancel, json!({ "gen": next - 1 }));
        let Ok(header) = serde_json::to_value(&request) else {
            return next;
        };
        if let Err(error) = self.service.writer.try_send_frame(&Frame::json(header))
            && !self.service.closing.load(Ordering::Acquire)
        {
            fault(
                &self.inner,
                &self.service,
                Fault::Write(format!("cancel write: {error}")),
                None,
            );
        }
        next
    }

    /// Cancels the service's work registered under `scope` — and nothing else: no generation
    /// bump, so every waiter stays registered, work of other scopes runs to completion and the
    /// next requests go out under the same generation. Written like the cancel of
    /// [`Self::bump_gen`] (best effort, never blocking): `false` when it was dropped because
    /// another write is in progress or the socket is full, in which case the scoped work
    /// simply completes. Only a broken socket faults the service.
    pub fn cancel_scope(&self, scope: &str) -> bool {
        let generation = self.generation();
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let request = Request::new(
            id,
            generation,
            Op::Cancel,
            json!({ "gen": generation, "scope": scope }),
        );
        let Ok(header) = serde_json::to_value(&request) else {
            return false;
        };
        match self.service.writer.try_send_frame(&Frame::json(header)) {
            Ok(written) => written,
            Err(error) => {
                if !self.service.closing.load(Ordering::Acquire) {
                    fault(
                        &self.inner,
                        &self.service,
                        Fault::Write(format!("cancel write: {error}")),
                        None,
                    );
                }
                false
            }
        }
    }

    /// Current lifecycle state.
    #[must_use]
    pub fn state(&self) -> ServiceState {
        self.service.state.lock().clone()
    }

    /// Whether the process has been reaped.
    #[must_use]
    pub fn reaped(&self) -> bool {
        *self.service.reaped.lock()
    }
}

struct Waiter {
    id: u64,
    generation: u32,
    /// When the service announced it started the request; the deadline counts from here.
    started: Mutex<Option<Instant>>,
    done: Mutex<Option<ScodeResult<Delivered>>>,
    cv: Condvar,
}

impl Waiter {
    fn mark_started(&self) {
        let mut started = self.started.lock();
        if started.is_none() {
            *started = Some(Instant::now());
        }
        self.cv.notify_all();
    }

    /// Deadline of this waiter: `timeout` after the service started the job, or after the
    /// request was written when the service does not announce starts.
    fn deadline(&self, enqueued: Instant, timeout: Duration) -> Instant {
        self.started.lock().unwrap_or(enqueued) + timeout
    }

    fn settle(&self, result: ScodeResult<Delivered>) {
        let mut done = self.done.lock();
        if done.is_none() {
            *done = Some(result);
            self.cv.notify_all();
        }
    }
}

#[derive(Default)]
struct Timers {
    hidden: Option<Instant>,
    kill_at: Option<Instant>,
}

struct Service {
    seq: u64,
    key: ServiceKey,
    pid: i32,
    writer: Channel,
    generation: AtomicU32,
    waiters: Mutex<HashMap<u64, Arc<Waiter>>>,
    state: Mutex<ServiceState>,
    timers: Mutex<Timers>,
    child: Mutex<Option<Child>>,
    wake: OwnedFd,
    reaped: Mutex<bool>,
    reaped_cv: Condvar,
    closing: AtomicBool,
    exited: AtomicBool,
    /// Process groups the service reported and not yet retired or killed.
    pgids: Mutex<Vec<i32>>,
}

impl Service {
    fn bump_gen(&self) -> u32 {
        let next = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
        let released: Vec<Arc<Waiter>> = {
            let mut waiters = self.waiters.lock();
            let released = waiters
                .iter()
                .filter(|(_, waiter)| waiter.generation < next)
                .map(|(id, _)| *id)
                .collect::<Vec<_>>();
            released
                .iter()
                .filter_map(|id| waiters.remove(id))
                .collect()
        };
        for waiter in released {
            waiter.settle(Err(ScodeError::new(
                ErrorCode::Cancelled,
                "superseded by generation bump",
            )
            .with_detail(format!("generation:{next}"))));
        }
        next
    }

    /// Signals the process group unless the child was already reaped: a reaped pid may have
    /// been recycled, and `killpg` would then hit an unrelated group. While the child is alive
    /// or a zombie its pid is pinned, so the group id is still ours. The process groups the
    /// service reported are killed on every call, reaped or not: outliving the service is
    /// exactly what they must not do.
    ///
    /// Serialized with the reap through the `child` lock: a `killpg` can never land between
    /// the `waitpid` that frees the pid and the `exited` flag that marks it freed.
    fn kill_group(&self) {
        let _child = self.child.lock();
        self.kill_group_pinned();
    }

    /// `kill_group` for a caller that already holds the `child` lock.
    fn kill_group_pinned(&self) {
        if !self.exited.load(Ordering::Acquire) && !*self.reaped.lock() {
            kill_group(self.pid);
        }
        self.kill_extra_groups();
    }

    fn kill_extra_groups(&self) {
        for pgid in self.pgids.lock().iter() {
            kill_group(*pgid);
        }
    }

    /// Registers a process group the service announced so every kill of the service's own
    /// group reaches it too. Only a group led by a descendant of the service is taken: a
    /// service must not aim the host's `killpg` anywhere else. Its own group (killed anyway),
    /// pid 0 and 1 and the host's group are refused whatever their ancestry. Returns whether
    /// the group is now tracked.
    fn track_group(&self, pgid: u32) -> bool {
        let Some(pgid) = i32::try_from(pgid).ok().filter(|pgid| *pgid > 1) else {
            return false;
        };
        if pgid == self.pid
            || pgid == rustix::process::getpgrp().as_raw_pid()
            || !group_descends_from(pgid, self.pid)
        {
            return false;
        }
        let mut groups = self.pgids.lock();
        if !groups.contains(&pgid) {
            groups.push(pgid);
        }
        true
    }

    /// Retires a group on the service's `pgid_clear` notice: never killed again.
    fn forget_group(&self, pgid: u32) {
        if let Ok(pgid) = i32::try_from(pgid) {
            self.pgids.lock().retain(|group| *group != pgid);
        }
    }

    fn wake_reader(&self) {
        let _ = crate::ipc::retry_on_intr(|| rustix::io::write(&self.wake, &[1]));
    }

    /// Reaps the child if it has exited. The group is signalled first, while the zombie still
    /// pins the pid: a leftover member of the group (a non-`setsid` grandchild) never outlives
    /// the reap, and no `killpg` ever follows a reap. The reap only happens once the child is
    /// known to be a zombie, under the same lock as `kill_group`, so every reap is preceded by
    /// exactly one group kill and no kill can race the freed pid.
    fn try_wait(&self) -> Option<ExitStatus> {
        let mut guard = self.child.lock();
        let child = guard.as_mut()?;
        if !self.exited.load(Ordering::Acquire) {
            if !Self::exited_unreaped(self.pid) {
                return None;
            }
            self.kill_group_pinned();
        }
        let status = child.try_wait().ok().flatten();
        if status.is_some() {
            self.exited.store(true, Ordering::Release);
        }
        status
    }

    /// `waitid(P_PID, WEXITED | WNOHANG | WNOWAIT)`: exited but not yet reaped.
    fn exited_unreaped(pid: i32) -> bool {
        Pid::from_raw(pid).is_some_and(|pid| {
            waitid(
                WaitId::Pid(pid),
                WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT,
            )
            .map(|status| status.is_some())
            .unwrap_or(false)
        })
    }

    fn drain_waiters(&self) -> Vec<Arc<Waiter>> {
        self.waiters
            .lock()
            .drain()
            .map(|(_, waiter)| waiter)
            .collect()
    }
}

fn is_disconnect(error: &ScodeError) -> bool {
    error.message.contains("Connection reset by peer") || error.message.contains("Broken pipe")
}

#[derive(Clone, Debug)]
enum Fault {
    Deadline { ms: u128 },
    Protocol(String),
    Reader(String),
    Exit(ExitStatus),
    EofWithWaiters(usize),
    Write(String),
}

impl Fault {
    fn reason(&self) -> String {
        match self {
            Fault::Deadline { ms, .. } => format!("deadline {ms} ms"),
            Fault::Protocol(message) => format!("protocol violation: {message}"),
            Fault::Reader(message) => format!("reader panicked: {message}"),
            Fault::Exit(status) => match status.signal() {
                Some(signal) => format!("killed by signal {signal}"),
                None => format!("exit code {}", status.code().unwrap_or(-1)),
            },
            Fault::EofWithWaiters(count) => format!("eof with {count} pending"),
            Fault::Write(message) => format!("write failed: {message}"),
        }
    }

    fn generic_error(&self) -> ScodeError {
        match self {
            Fault::Protocol(message) => ScodeError::new(ErrorCode::Parse, message.clone()),
            Fault::Deadline { .. } => {
                ScodeError::new(ErrorCode::Timeout, "service faulted").with_detail(self.reason())
            }
            other => {
                ScodeError::new(ErrorCode::Cancelled, "service faulted").with_detail(other.reason())
            }
        }
    }
}

struct State {
    services: HashMap<u64, Arc<Service>>,
    quarantined: HashMap<ServiceKey, String>,
    seq: u64,
    reaper_alive: bool,
    threads_alive: usize,
}

struct Inner {
    config: SupervisorConfig,
    locator: ServiceLocator,
    limits: Limits,
    state: Mutex<State>,
    timer_cv: Condvar,
    next_id: AtomicU64,
    stale_dropped: AtomicU64,
    spawned_total: AtomicU64,
    scope: Option<MemoryScope>,
    memory_limit: Mutex<MemoryLimitStatus>,
}

struct ThreadGuard(Arc<Inner>);

impl ThreadGuard {
    /// Taken by a thread that has started: its drop lowers `threads_alive`. The count is
    /// raised by the spawner under its own lock, so it is visible at once, and undone there
    /// when the start fails; nothing a failed `spawn` drops ever touches that lock.
    const fn exiting_after(inner: Arc<Inner>) -> Self {
        Self(inner)
    }
}

impl Drop for ThreadGuard {
    fn drop(&mut self) {
        let mut state = self.0.state.lock();
        state.threads_alive -= 1;
        self.0.timer_cv.notify_all();
    }
}

/// Supervisor of C3 service processes. Create one per host.
pub struct Supervisor {
    inner: Arc<Inner>,
}

impl Supervisor {
    /// Creates a supervisor. No threads and no service processes until the first
    /// [`Self::spawn`]; with `memory_limit` set, the systemd user manager is probed once here
    /// (a throwaway scope running `/bin/true`, bounded by [`PROBE_TIMEOUT`]).
    pub fn new(config: SupervisorConfig) -> Self {
        let locator = ServiceLocator::new(
            BundledRoot(config.services_dir.clone()),
            DataDir(config.data_dir.clone()),
        );
        let (scope, memory_limit) = match config.memory_limit {
            Some(limit) => match MemoryScope::available(limit, PROBE_TIMEOUT) {
                Ok(scope) => (
                    Some(scope.clone()),
                    MemoryLimitStatus::Applied(scope.describe()),
                ),
                Err(reason) => (None, MemoryLimitStatus::MemtagOnly(reason)),
            },
            None => (None, MemoryLimitStatus::Disabled),
        };
        Self {
            inner: Arc::new(Inner {
                locator,
                limits: Limits::default(),
                state: Mutex::new(State {
                    services: HashMap::new(),
                    quarantined: HashMap::new(),
                    seq: 0,
                    reaper_alive: false,
                    threads_alive: 0,
                }),
                timer_cv: Condvar::new(),
                next_id: AtomicU64::new(1),
                stale_dropped: AtomicU64::new(0),
                spawned_total: AtomicU64::new(0),
                scope,
                memory_limit: Mutex::new(memory_limit),
                config,
            }),
        }
    }

    /// Configuration.
    #[must_use]
    pub fn config(&self) -> &SupervisorConfig {
        &self.inner.config
    }

    /// Current counters.
    #[must_use]
    pub fn stats(&self) -> SupervisorStats {
        let state = self.inner.state.lock();
        SupervisorStats {
            active: state.services.len(),
            reaper_alive: state.reaper_alive,
            threads_alive: state.threads_alive,
            stale_dropped: self.inner.stale_dropped.load(Ordering::Relaxed),
            quarantined: state.quarantined.keys().map(ToString::to_string).collect(),
            spawned_total: self.inner.spawned_total.load(Ordering::Relaxed),
            memory_limit: self.inner.memory_limit.lock().clone(),
        }
    }

    /// Quarantined keys with reasons.
    #[must_use]
    pub fn quarantined(&self) -> Vec<(ServiceKey, String)> {
        self.inner
            .state
            .lock()
            .quarantined
            .iter()
            .map(|(key, reason)| (key.clone(), reason.clone()))
            .collect()
    }

    /// Lifts the quarantine of `key`. Returns whether the key was quarantined.
    pub fn release_quarantine(&self, key: &ServiceKey) -> bool {
        self.inner.state.lock().quarantined.remove(key).is_some()
    }

    /// Spawns `id` with `launch`. Refuses a quarantined key and a second live process for
    /// the same key.
    pub fn spawn(&self, id: &ServiceId, launch: Launch) -> ScodeResult<ServiceHandle> {
        let key = ServiceKey {
            id: id.clone(),
            subject: match &launch.identity {
                Some(name) => Subject::Named(name.clone()),
                None => {
                    let stat = rustix::fs::fstat(launch.doc.as_fd()).map_err(io_error)?;
                    Subject::Document(DocIdentity {
                        dev: stat.st_dev,
                        ino: stat.st_ino,
                    })
                }
            },
        };
        {
            let state = self.inner.state.lock();
            if let Some(reason) = state.quarantined.get(&key) {
                return Err(quarantined_error(&key, reason));
            }
            if state.services.values().any(|service| service.key == key) {
                return Err(ScodeError::conflict(format!(
                    "a process for {key} is already running"
                )));
            }
        }
        let resolved = self.inner.locator.resolve(id, None)?;
        let mut command = match &self.inner.scope {
            Some(scope) => {
                let unit = format!(
                    "scode-{}-{}-{}",
                    id.as_str(),
                    std::process::id(),
                    UNIT_SEQ.fetch_add(1, Ordering::Relaxed)
                );
                let mut command = Command::new(scope.program());
                command.args(scope.prefix(&unit)?);
                command.arg(&resolved.path);
                command
            }
            None => Command::new(&resolved.path),
        };
        if launch.sandbox {
            let json = serde_json::to_string(&self.inner.config.sandbox)
                .map_err(|error| ScodeError::internal(format!("sandbox policy: {error}")))?;
            command.arg("--sandbox").arg(json);
        }
        command
            .args(&launch.args)
            .env_clear()
            .envs(MemoryScope::bus_env())
            .envs(launch.env.iter().map(|(key, value)| (key, value)))
            .stdin(Stdio::from(launch.doc))
            .stdout(Stdio::inherit())
            .stderr(Stdio::null())
            .process_group(0);
        let (parent, child_end) =
            std::os::unix::net::UnixStream::pair().map_err(ScodeError::from)?;
        let child_end: OwnedFd = child_end.into();
        command.stdout(Stdio::from(child_end));
        let child = command.spawn().map_err(|error| {
            ScodeError::new(
                ErrorCode::Io,
                format!("spawn {}: {error}", resolved.path.display()),
            )
        })?;
        let reader = parent.try_clone().map_err(ScodeError::from)?;
        let (wake_reader, wake) = pipe_with(PipeFlags::CLOEXEC).map_err(io_error)?;
        self.register(key, child, parent, reader, wake_reader, wake)
    }

    fn register(
        &self,
        key: ServiceKey,
        mut child: Child,
        parent: std::os::unix::net::UnixStream,
        reader: std::os::unix::net::UnixStream,
        wake_reader: OwnedFd,
        wake: OwnedFd,
    ) -> ScodeResult<ServiceHandle> {
        let mut state = self.inner.state.lock();
        let refused = state
            .quarantined
            .get(&key)
            .cloned()
            .map(|reason| quarantined_error(&key, &reason))
            .or_else(|| {
                state
                    .services
                    .values()
                    .any(|service| service.key == key)
                    .then(|| {
                        ScodeError::conflict(format!("a process for {key} is already running"))
                    })
            });
        if let Some(error) = refused {
            drop(state);
            kill_group(child.id() as i32);
            let _ = child.wait();
            return Err(error);
        }
        state.seq += 1;
        let seq = state.seq;
        let pid = child.id() as i32;
        let service = Arc::new(Service {
            seq,
            key,
            pid,
            writer: Channel::new(parent, self.inner.limits),
            generation: AtomicU32::new(0),
            waiters: Mutex::new(HashMap::new()),
            state: Mutex::new(ServiceState::Active),
            timers: Mutex::new(Timers::default()),
            child: Mutex::new(Some(child)),
            wake,
            reaped: Mutex::new(false),
            reaped_cv: Condvar::new(),
            closing: AtomicBool::new(false),
            exited: AtomicBool::new(false),
            pgids: Mutex::new(Vec::new()),
        });
        state.services.insert(seq, service.clone());
        let reader = spawn_thread(&self.inner, &mut state, {
            let inner = self.inner.clone();
            let service = service.clone();
            move || reader_main(&inner, service, reader, wake_reader)
        });
        let timer = reader
            .is_ok()
            .then(|| ensure_timer(&self.inner, &mut state));
        self.inner.timer_cv.notify_all();
        drop(state);
        let started = match (reader, timer) {
            (Err(error), _) => Err(("reader", error, false)),
            (_, Some(Err(error))) => Err(("timer", error, true)),
            _ => Ok(()),
        };
        if let Err((thread, error, reader_alive)) = started {
            self.discard(&service, reader_alive);
            return Err(ScodeError::new(
                ErrorCode::Io,
                format!("start {thread} thread for {}: {error}", service.key),
            ));
        }
        self.inner.spawned_total.fetch_add(1, Ordering::Relaxed);
        Ok(ServiceHandle {
            inner: self.inner.clone(),
            service,
        })
    }

    /// Takes back a service whose reader or timer thread could not start, after the global
    /// lock is released: the child is killed and reaped, the key stays free and nothing is
    /// quarantined (the host, not the service, failed).
    fn discard(&self, service: &Arc<Service>, reader_alive: bool) {
        self.inner.state.lock().services.remove(&service.seq);
        service.kill_group();
        if reader_alive {
            service.closing.store(true, Ordering::Release);
            let _ = service.writer.shutdown_read();
            service.wake_reader();
            return;
        }
        let mut reaped = service.reaped.lock();
        if let Some(mut child) = service.child.lock().take() {
            let _ = child.wait();
        }
        *reaped = true;
        service.reaped_cv.notify_all();
    }

    /// Sends one request and waits for its reply or `timeout`. Never replays.
    ///
    /// `timeout` is the service's budget for the job: it starts when the service announces
    /// that it began the request ([`crate::ipc::started_notice`], sent by `child::run` and
    /// `child::run_concurrent`), so time queued behind earlier requests of the same service
    /// is not counted; a service that does not announce starts is timed from the write.
    pub fn request(
        &self,
        handle: &ServiceHandle,
        op: Op,
        params: Value,
        timeout: Duration,
    ) -> ScodeResult<Delivered> {
        let service = &handle.service;
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let generation = service.generation.load(Ordering::Acquire);
        self.request_with(handle, Request::new(id, generation, op, params), timeout)
    }

    /// [`Self::request`] under the cancellation `scope`: a [`ServiceHandle::cancel_scope`] of
    /// that scope cancels this request while it is queued or running (answered `E_CANCELLED`)
    /// without touching requests of other scopes or the generation.
    pub fn request_scoped(
        &self,
        handle: &ServiceHandle,
        op: Op,
        params: Value,
        scope: &str,
        timeout: Duration,
    ) -> ScodeResult<Delivered> {
        let service = &handle.service;
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let generation = service.generation.load(Ordering::Acquire);
        self.request_with(
            handle,
            Request::scoped(id, generation, op, params, scope),
            timeout,
        )
    }

    fn request_with(
        &self,
        handle: &ServiceHandle,
        request: Request,
        timeout: Duration,
    ) -> ScodeResult<Delivered> {
        let service = &handle.service;
        let id = request.id;
        let generation = request.generation;
        let started = Instant::now();
        // why: a request that cannot be framed (huge op name) was never seen by the service;
        // it is refused here and is not a fault of the key.
        let frame = serde_json::to_value(&request)
            .map_err(|error| ScodeError::internal(format!("request: {error}")))
            .and_then(|header| Frame::with_json_field(header, "params", &self.inner.limits))?;
        let waiter = Arc::new(Waiter {
            id,
            generation,
            started: Mutex::new(None),
            done: Mutex::new(None),
            cv: Condvar::new(),
        });
        {
            // why: the state check and the waiter insert share one hold of the state lock, so
            // a concurrent close() either refuses this request or drains its waiter; a request
            // that slips past a close must not be faulted as a service failure below.
            let state = service.state.lock();
            match &*state {
                ServiceState::Active | ServiceState::Hidden => {}
                ServiceState::Quarantined { reason } => {
                    return Err(quarantined_error(&service.key, reason));
                }
                ServiceState::Closed => {
                    return Err(ScodeError::new(ErrorCode::Cancelled, "service closed"));
                }
            }
            service.waiters.lock().insert(id, waiter.clone());
        }
        if service.generation.load(Ordering::Acquire) != generation {
            service.waiters.lock().remove(&id);
            return Err(
                ScodeError::new(ErrorCode::Cancelled, "superseded by generation bump").with_detail(
                    format!("generation:{}", service.generation.load(Ordering::Acquire)),
                ),
            );
        }
        if let Err(error) = service.writer.send_frame(&frame) {
            service.waiters.lock().remove(&id);
            if service.closing.load(Ordering::Acquire) {
                return Err(ScodeError::new(ErrorCode::Cancelled, "service closed"));
            }
            fault(&self.inner, service, Fault::Write(error.to_string()), None);
            return Err(ScodeError::new(
                ErrorCode::Io,
                format!("request write: {error}"),
            ));
        }
        let mut done = waiter.done.lock();
        while done.is_none() {
            let deadline = waiter.deadline(started, timeout);
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            waiter.cv.wait_for(&mut done, deadline - now);
        }
        if let Some(result) = done.take() {
            return result.map(|mut delivered| {
                delivered.elapsed = started.elapsed();
                delivered
            });
        }
        drop(done);
        let ms = timeout.as_millis();
        let specific =
            ScodeError::new(ErrorCode::Timeout, "deadline").with_detail(format!("deadline:{ms}"));
        fault(
            &self.inner,
            service,
            Fault::Deadline { ms },
            Some((id, specific.clone())),
        );
        match waiter.done.lock().take() {
            Some(result) => result,
            None => Err(specific),
        }
    }

    /// [`Self::request`] with the configured default timeout.
    pub fn request_default(
        &self,
        handle: &ServiceHandle,
        op: Op,
        params: Value,
    ) -> ScodeResult<Delivered> {
        let timeout = self.inner.config.request_timeout;
        self.request(handle, op, params, timeout)
    }

    /// Arms the hidden shutdown timer (single shot).
    pub fn hide(&self, handle: &ServiceHandle) {
        let service = &handle.service;
        {
            let mut state = service.state.lock();
            if *state == ServiceState::Active {
                *state = ServiceState::Hidden;
            }
            service.timers.lock().hidden = Some(Instant::now() + self.inner.config.hidden_shutdown);
        }
        self.inner.timer_cv.notify_all();
    }

    /// Cancels the hidden shutdown timer.
    pub fn show(&self, handle: &ServiceHandle) {
        let service = &handle.service;
        {
            let mut state = service.state.lock();
            if *state == ServiceState::Hidden {
                *state = ServiceState::Active;
            }
            service.timers.lock().hidden = None;
        }
        self.inner.timer_cv.notify_all();
    }

    /// Closes: socket write side down → EOF exit → after `kill_grace` `killpg` → reaped.
    /// Blocks until the process is reaped, at most `kill_grace + REAP_GRACE`. Idempotent.
    /// The process groups the service reported are killed with it.
    pub fn close(&self, handle: &ServiceHandle) -> ScodeResult<()> {
        close(&self.inner, &handle.service)
    }

    /// Whether the timer thread exists.
    #[must_use]
    pub fn reaper_alive(&self) -> bool {
        self.inner.state.lock().reaper_alive
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        let services: Vec<Arc<Service>> =
            self.inner.state.lock().services.values().cloned().collect();
        for service in services {
            service.kill_group();
            for waiter in service.drain_waiters() {
                waiter.settle(Err(ScodeError::new(
                    ErrorCode::Cancelled,
                    "supervisor dropped",
                )));
            }
            let _ = service.writer.shutdown_write();
            let _ = service.writer.shutdown_read();
            service.wake_reader();
        }
        self.inner.timer_cv.notify_all();
    }
}

fn kill_group(pid: i32) {
    if let Some(pid) = Pid::from_raw(pid) {
        let _ = kill_process_group(pid, Signal::KILL);
    }
}

/// `(ppid, pgrp)` of `/proc/<pid>/stat`, whose command name may contain spaces.
fn proc_stat(pid: i32) -> Option<(i32, i32)> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let mut fields = text.rsplit_once(')')?.1.split_whitespace().skip(1);
    let ppid = fields.next()?.parse().ok()?;
    let pgrp = fields.next()?.parse().ok()?;
    Some((ppid, pgrp))
}

/// Whether `pid` or one of its ancestors is `ancestor` (bounded: a cycle would need a
/// broken `/proc`).
fn reaches(pid: i32, ancestor: i32) -> bool {
    let mut current = pid;
    for _ in 0..64 {
        if current == ancestor {
            return true;
        }
        let Some((ppid, _)) = proc_stat(current) else {
            return false;
        };
        if ppid <= 0 || ppid == current {
            return false;
        }
        current = ppid;
    }
    false
}

/// Whether process group `pgid` has a member that descends from `ancestor`: its leader
/// while it exists, else any surviving member (a group outlives its leader).
fn group_descends_from(pgid: i32, ancestor: i32) -> bool {
    if proc_stat(pgid).is_some_and(|(_, pgrp)| pgrp == pgid) {
        return reaches(pgid, ancestor);
    }
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return false;
    };
    entries
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse::<i32>().ok())
        .filter(|pid| proc_stat(*pid).is_some_and(|(_, pgrp)| pgrp == pgid))
        .any(|pid| reaches(pid, ancestor))
}

fn io_error(error: rustix::io::Errno) -> ScodeError {
    ScodeError::from(std::io::Error::from(error))
}

fn quarantined_error(key: &ServiceKey, reason: &str) -> ScodeError {
    ScodeError::new(ErrorCode::Permission, format!("{key} is quarantined"))
        .with_detail(reason.to_owned())
}

fn spawn_thread(
    inner: &Arc<Inner>,
    state: &mut MutexGuard<'_, State>,
    body: impl FnOnce() + Send + 'static,
) -> std::io::Result<()> {
    state.threads_alive += 1;
    let held = inner.clone();
    let spawned = thread_builder(ThreadKind::Reader).spawn(move || {
        let _guard = ThreadGuard::exiting_after(held);
        body();
    });
    if spawned.is_err() {
        state.threads_alive -= 1;
    }
    spawned.map(|_| ())
}

fn ensure_timer(inner: &Arc<Inner>, state: &mut MutexGuard<'_, State>) -> std::io::Result<()> {
    if state.reaper_alive {
        return Ok(());
    }
    state.reaper_alive = true;
    state.threads_alive += 1;
    let held = inner.clone();
    let weak = Arc::downgrade(inner);
    let spawned = thread_builder(ThreadKind::Timer).spawn(move || {
        let _guard = ThreadGuard::exiting_after(held);
        timer_main(weak);
    });
    if spawned.is_err() {
        state.reaper_alive = false;
        state.threads_alive -= 1;
    }
    spawned.map(|_| ())
}

/// Which supervisor thread [`fail_thread_spawns`] refuses to start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThreadKind {
    /// The per-service reply reader.
    Reader,
    /// The shared hide/kill timer.
    Timer,
}

#[cfg(feature = "mock")]
static FAIL_SPAWN: AtomicU8 = AtomicU8::new(0);

/// Tests only (`mock` feature): makes every attempt to start `kind` fail with the error the OS
/// reports for an exhausted thread budget, until reset with `None`.
#[cfg(feature = "mock")]
pub fn fail_thread_spawns(kind: Option<ThreadKind>) {
    let encoded = match kind {
        None => 0,
        Some(ThreadKind::Reader) => 1,
        Some(ThreadKind::Timer) => 2,
    };
    FAIL_SPAWN.store(encoded, Ordering::Release);
}

#[cfg(feature = "mock")]
fn spawn_fails(kind: ThreadKind) -> bool {
    let expected = match kind {
        ThreadKind::Reader => 1,
        ThreadKind::Timer => 2,
    };
    FAIL_SPAWN.load(Ordering::Acquire) == expected
}

fn thread_builder(kind: ThreadKind) -> std::thread::Builder {
    let name = match kind {
        ThreadKind::Reader => "scode-service-reader",
        ThreadKind::Timer => "scode-service-timer",
    };
    let builder = std::thread::Builder::new().name(name.into());
    #[cfg(feature = "mock")]
    if spawn_fails(kind) {
        return builder.stack_size(1 << 47);
    }
    builder
}

/// Quarantines the service key (first reason wins) and answers every waiter exactly once.
fn fault(
    inner: &Arc<Inner>,
    service: &Arc<Service>,
    fault: Fault,
    specific: Option<(u64, ScodeError)>,
) {
    let reason = {
        let mut state = service.state.lock();
        if matches!(&*state, ServiceState::Quarantined { .. }) {
            None
        } else {
            let reason = fault.reason();
            *state = ServiceState::Quarantined {
                reason: reason.clone(),
            };
            Some(reason)
        }
    };
    service.kill_group();
    let _ = service.writer.shutdown_read();
    if let Some(reason) = reason {
        inner
            .state
            .lock()
            .quarantined
            .insert(service.key.clone(), reason);
    }
    let generic = fault.generic_error();
    for waiter in service.drain_waiters() {
        let error = match &specific {
            Some((id, error)) if *id == waiter.id => error.clone(),
            _ => generic.clone(),
        };
        waiter.settle(Err(error));
    }
    inner.timer_cv.notify_all();
}

fn close(inner: &Arc<Inner>, service: &Arc<Service>) -> ScodeResult<()> {
    if service.closing.swap(true, Ordering::AcqRel) {
        let bound = inner.config.kill_grace + REAP_GRACE;
        return wait_reaped(service, Instant::now() + bound, bound);
    }
    {
        let mut state = service.state.lock();
        if !matches!(&*state, ServiceState::Quarantined { .. }) {
            *state = ServiceState::Closed;
        }
        let mut timers = service.timers.lock();
        timers.hidden = None;
        timers.kill_at = Some(Instant::now() + inner.config.kill_grace);
    }
    let shutdown = service.writer.shutdown_write();
    for waiter in service.drain_waiters() {
        waiter.settle(Err(ScodeError::new(ErrorCode::Cancelled, "service closed")));
    }
    inner.timer_cv.notify_all();
    service.wake_reader();
    inner.timer_cv.notify_all();
    shutdown?;
    let _ = service.writer.shutdown_read();
    let bound = inner.config.kill_grace + REAP_GRACE;
    let limit = Instant::now() + bound;
    reap(inner, service, limit);
    let _ = service.writer.shutdown_read();
    wait_reaped(service, limit, bound)?;
    service.kill_group();
    Ok(())
}

fn wait_reaped(service: &Arc<Service>, limit: Instant, bound: Duration) -> ScodeResult<()> {
    let mut reaped = service.reaped.lock();
    while !*reaped {
        let now = Instant::now();
        if now >= limit {
            drop(reaped);
            service.kill_group();
            return Err(ScodeError::new(
                ErrorCode::Io,
                format!("service {} did not exit within {bound:?}", service.pid),
            ));
        }
        service.reaped_cv.wait_for(&mut reaped, limit - now);
    }
    Ok(())
}

/// Reaps with `try_wait` until `limit`: `killpg` once `kill_grace` has elapsed and once more
/// at `limit` (never after a reap). `None` when the process outlived the bound
/// (uninterruptible); the child is then released without a `wait` and stays a zombie of the
/// host until it exits.
fn reap(inner: &Arc<Inner>, service: &Arc<Service>, limit: Instant) -> Option<ExitStatus> {
    let started = Instant::now();
    let kill_at = started + inner.config.kill_grace;
    let mut killed = false;
    loop {
        if let Some(status) = service.try_wait() {
            return Some(status);
        }
        let now = Instant::now();
        if now >= limit {
            service.kill_group();
            return None;
        }
        if !killed && now >= kill_at {
            service.kill_group();
            killed = true;
        }
        std::thread::sleep(if now - started < REAP_FINE_WINDOW {
            REAP_TICK_FINE
        } else {
            REAP_TICK
        });
    }
}

fn reader_main(
    inner: &Arc<Inner>,
    service: Arc<Service>,
    reader: std::os::unix::net::UnixStream,
    wake: OwnedFd,
) {
    let mut channel = Channel::new(reader, inner.limits);
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        read_loop(inner, &service, &mut channel, &wake)
    }));
    let outcome_fault = match outcome {
        Ok(fault) => fault,
        Err(payload) => Fault::Reader(
            payload
                .downcast_ref::<&str>()
                .map(|text| (*text).to_owned())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "non-string panic payload".to_owned()),
        ),
    };
    if let Some(protocol) = stream_fault(&outcome_fault) {
        fault(inner, &service, protocol, None);
    }
    let status = reap(
        inner,
        &service,
        Instant::now() + inner.config.kill_grace + REAP_GRACE,
    );
    let pending = service.waiters.lock().len();
    let decided = match (outcome_fault, status.as_ref().map(ExitStatus::success)) {
        (Fault::Protocol(_) | Fault::Reader(_), _) => None,
        // why: close() shuts the host's read side, so a service answering on its way out can
        // hit EPIPE and exit non-zero; a host-initiated close is never a fault.
        (_, Some(false)) if service.closing.load(Ordering::Acquire) => None,
        (_, Some(false)) => status.map(Fault::Exit),
        (_, Some(true)) if pending > 0 => Some(Fault::EofWithWaiters(pending)),
        _ => None,
    };
    if let Some(decided) = decided {
        fault(inner, &service, decided, None);
    }
    finish(inner, &service);
}

fn stream_fault(fault: &Fault) -> Option<Fault> {
    match fault {
        Fault::Protocol(_) | Fault::Reader(_) => Some(fault.clone()),
        _ => None,
    }
}

enum Ready {
    Socket,
    Wake,
}

fn wait_readable(
    stream: &std::os::unix::net::UnixStream,
    wake: &OwnedFd,
) -> rustix::io::Result<Ready> {
    let mut fds = [
        PollFd::new(stream, PollFlags::IN),
        PollFd::new(wake, PollFlags::IN),
    ];
    loop {
        match poll(&mut fds, None) {
            // why: a signal (profiler sampler, timer) interrupts poll with EINTR even under
            // SA_RESTART; it says nothing about the service.
            Err(rustix::io::Errno::INTR) => continue,
            other => {
                other?;
            }
        }
        let socket = fds[0].revents();
        if socket.contains(PollFlags::IN)
            || socket.intersects(PollFlags::ERR | PollFlags::HUP | PollFlags::NVAL)
        {
            return Ok(Ready::Socket);
        }
        let pipe = fds[1].revents();
        if pipe.contains(PollFlags::IN) || pipe.intersects(PollFlags::HUP | PollFlags::ERR) {
            return Ok(Ready::Wake);
        }
    }
}

fn read_loop(
    inner: &Arc<Inner>,
    service: &Arc<Service>,
    channel: &mut Channel,
    wake: &OwnedFd,
) -> Fault {
    loop {
        match wait_readable(channel.stream(), wake) {
            Ok(Ready::Socket) => {}
            Ok(Ready::Wake) | Err(_) => return Fault::Exit(ExitStatus::from_raw(0)),
        }
        let received = match channel.recv() {
            Ok(Some(received)) => received,
            Ok(None) => return Fault::Exit(ExitStatus::from_raw(0)),
            Err(error) if is_disconnect(&error) => return Fault::Exit(ExitStatus::from_raw(0)),
            // why: close() shut the read side down to unblock this thread; the cut frame is
            // ours, not a protocol violation by the service.
            Err(_) if service.closing.load(Ordering::Acquire) => {
                return Fault::Exit(ExitStatus::from_raw(0));
            }
            Err(error) => return Fault::Protocol(error.to_string()),
        };
        let Received { mut frame, fds } = received;
        if let Err(error) = frame.reassemble() {
            return Fault::Protocol(format!("reply payload: {error}"));
        }
        if let Some(notice) = as_notice(&frame.header) {
            match notice {
                Notice::Started { id, generation } => {
                    let waiters = service.waiters.lock();
                    if let Some(waiter) = waiters.get(&id)
                        && waiter.generation == generation
                    {
                        waiter.mark_started();
                    }
                }
                Notice::Pgid(pgid) => {
                    service.track_group(pgid);
                }
                Notice::PgidClear(pgid) => {
                    service.forget_group(pgid);
                }
            }
            continue;
        }
        let Ok(reply) = Reply::from_header(&frame.header) else {
            return Fault::Protocol(format!("unparseable reply header: {}", frame.header));
        };
        if reply.generation() != service.generation.load(Ordering::Acquire) {
            inner.stale_dropped.fetch_add(1, Ordering::Relaxed);
            continue;
        }
        if let Reply::Ok(answer) = &reply
            && matches!(answer.pixels, Some(PixelSource::Shm(_)))
            && fds.is_empty()
        {
            return Fault::Protocol("shm reply without an fd".into());
        }
        if let Reply::Ok(answer) = &reply
            && let Some(PixelSource::Shm(shm)) = answer.pixels
            && let Some(reason) = fds
                .iter()
                .find_map(|fd| verify_shm_fd(fd.as_fd(), shm.len).err())
        {
            return Fault::Protocol(format!(
                "shm slot is not a sealed memfd: {}",
                reason.message
            ));
        }
        if let Some(waiter) = service.waiters.lock().remove(&reply.id()) {
            waiter.settle(Ok(Delivered {
                reply,
                pixels: frame.payload,
                fds,
                elapsed: Duration::ZERO,
            }));
        }
    }
}

fn finish(inner: &Arc<Inner>, service: &Arc<Service>) {
    {
        let mut state = service.state.lock();
        if !matches!(&*state, ServiceState::Quarantined { .. }) {
            *state = ServiceState::Closed;
        }
        let mut timers = service.timers.lock();
        timers.hidden = None;
        timers.kill_at = None;
    }
    // why: the reader is the only thread that registers reported groups and it is done, so
    // one last kill here covers them all and the list can be dropped: a late close() on this
    // handle must never hit a recycled pid.
    service.kill_extra_groups();
    service.pgids.lock().clear();
    for waiter in service.drain_waiters() {
        waiter.settle(Err(ScodeError::new(ErrorCode::Cancelled, "service exited")));
    }
    let mut global = inner.state.lock();
    global.services.remove(&service.seq);
    *service.reaped.lock() = true;
    service.reaped_cv.notify_all();
    inner.timer_cv.notify_all();
}

fn timer_main(weak: std::sync::Weak<Inner>) {
    loop {
        let Some(inner) = weak.upgrade() else {
            return;
        };
        let mut state = inner.state.lock();
        let now = Instant::now();
        let due: Vec<(Arc<Service>, bool)> = state
            .services
            .values()
            .filter_map(|service| {
                let mut timers = service.timers.lock();
                if timers.kill_at.is_some_and(|at| at <= now) {
                    timers.kill_at = None;
                    Some((service.clone(), true))
                } else if timers.hidden.is_some_and(|at| at <= now) {
                    timers.hidden = None;
                    Some((service.clone(), false))
                } else {
                    None
                }
            })
            .collect();
        if !due.is_empty() {
            drop(state);
            for (service, kill) in due {
                if kill {
                    service.kill_group();
                } else {
                    let _ = close(&inner, &service);
                }
            }
            continue;
        }
        let earliest = state
            .services
            .values()
            .flat_map(|service| {
                let timers = service.timers.lock();
                [timers.hidden, timers.kill_at].into_iter().flatten()
            })
            .min();
        match earliest {
            Some(at) if at <= now => {}
            Some(at) => {
                inner.timer_cv.wait_for(&mut state, at - now);
            }
            None if state.services.is_empty() => {
                state.reaper_alive = false;
                inner.timer_cv.notify_all();
                return;
            }
            None => {
                inner.timer_cv.wait(&mut state);
            }
        }
    }
}

#[allow(dead_code)]
fn _assert_send_sync(supervisor: &Supervisor) -> impl Send + Sync + '_ {
    supervisor
}
