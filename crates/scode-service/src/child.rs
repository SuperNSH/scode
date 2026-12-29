//! Service-side loop: every C3 service binary runs [`run`] on fd 1.
//!
//! Child contract (documented in `docs/ARCHITECTURE-EXTENSIONS.md` §6.3): fd 0 is the
//! read-only document, fd 1 is the socket (requests in, replies out), there is no path. The
//! binary applies its sandbox before reading byte 0 and exits 0 on EOF.

use std::collections::{HashSet, VecDeque};
use std::fs::File;
use std::io::Write;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::fs::FileExt;
use std::os::unix::net::UnixStream;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard};

use memfd::{FileSeal, MemfdOptions, SealsHashSet};
use rustix::event::{PollFd, PollFlags, poll};
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use serde_json::{Value, json};

use crate::ipc::{
    Channel, Frame, Limits, Op, PixelSource, Reply, Request, ShmSlot, WireError, retry_on_intr,
    started_notice,
};

/// Request handler of a service.
pub trait Dispatch: Send + 'static {
    /// Answers one request. Errors become structured `error` replies with the same id.
    fn call(&mut self, request: &Request) -> ScodeResult<Answer>;

    /// Hands over the hook [`run_concurrent`] cancels through; called once, before the first
    /// request. A dispatch that renders registers each in-flight cancellation here.
    fn set_cancel_hook(&mut self, _hook: CancelHook) {}

    /// Hands over the [`Notices`] queue; called once by [`run_concurrent`] before the first
    /// request, never by the synchronous loop.
    fn set_notices(&mut self, _notices: Notices) {}
}

impl<F> Dispatch for F
where
    F: FnMut(&Request) -> ScodeResult<Answer> + Send + 'static,
{
    fn call(&mut self, request: &Request) -> ScodeResult<Answer> {
        self(request)
    }
}

/// Exit code when the socket broke and no further reply can be delivered.
pub const EXIT_SOCKET: u8 = 1;

/// What a dispatch returns for one request.
#[derive(Debug, Default)]
pub struct Answer {
    /// Result JSON.
    pub result: Value,
    /// Pixel source, if the answer carries pixels.
    pub pixels: Option<PixelSource>,
    /// Inline RGBA8 payload (empty for `shm`/non-pixel answers).
    pub payload: Vec<u8>,
    /// fds to pass with the reply (the sealed memfd for `shm` answers).
    pub fds: Vec<OwnedFd>,
}

impl From<Value> for Answer {
    fn from(result: Value) -> Self {
        Self {
            result,
            ..Self::default()
        }
    }
}

impl Answer {
    /// Inline straight-RGBA8 answer; `payload.len()` must equal `w * h * 4`.
    pub fn inline(w: u32, h: u32, payload: Vec<u8>) -> Self {
        Self {
            pixels: Some(PixelSource::Inline(crate::ipc::PixelHeader { w, h })),
            payload,
            ..Self::default()
        }
    }
}

/// Cancellation registry of a concurrently served connection.
///
/// A `cancel { gen }` marks every generation `<= gen` cancelled and fires every registration
/// of those generations, whatever its scope; the worker asks again before it starts a request.
/// A `cancel { gen, scope }` bumps nothing: it fires only the registrations under that
/// `scope`, in flight or still queued.
#[derive(Clone, Default)]
pub struct CancelHook(Arc<HookInner>);

/// Cancellation flag of one job, shared by every registration made for it: the one
/// `run_concurrent` makes when the request arrives (keyed by the request's scope) and the
/// dispatch's own ([`CancelHook::track_scoped`]). `is_cancelled` turns true exactly once.
#[derive(Clone, Debug)]
pub struct CancelToken {
    flag: Arc<AtomicBool>,
    generation: u32,
    scope: Option<Arc<str>>,
}

impl CancelToken {
    /// Whether a generation bump or a scoped cancel fired this job.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::Acquire)
    }

    /// Generation the job was issued under.
    #[must_use]
    pub const fn generation(&self) -> u32 {
        self.generation
    }

    /// Scope the job was issued under, if any.
    #[must_use]
    pub fn scope(&self) -> Option<&str> {
        self.scope.as_deref()
    }
}

/// One registration: what it belongs to, the flag its [`CancelToken`] shares and the
/// canceller to fire, if any.
struct Entry {
    id: u32,
    generation: u32,
    scope: Option<Arc<str>>,
    request: Option<u64>,
    /// The request this registration serves: `request`, or for a dispatch's own registration
    /// the request that was running when it was made. A cancel counts each job once.
    job: Option<u64>,
    flag: Arc<AtomicBool>,
    canceller: Option<Box<dyn Fn() + Send>>,
}

#[derive(Default)]
struct HookInner {
    /// Cancelled through generation `through - 1`; `0` means nothing was cancelled yet.
    through: AtomicU32,
    next: AtomicU32,
    in_flight: Mutex<Vec<Entry>>,
    /// Id of the request the worker is dispatching.
    running: Mutex<Option<u64>>,
}

fn fire(entry: Entry) {
    entry.flag.store(true, Ordering::Release);
    if let Some(canceller) = entry.canceller {
        canceller();
    }
}

impl std::fmt::Debug for CancelHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CancelHook")
            .field("cancelled_through", &self.cancelled_through())
            .finish()
    }
}

impl CancelHook {
    /// The highest generation cancelled so far.
    #[must_use]
    pub fn cancelled_through(&self) -> Option<u32> {
        match self.0.through.load(Ordering::Acquire) {
            0 => None,
            through => Some(through - 1),
        }
    }

    /// Whether work of `generation` must not start or continue.
    #[must_use]
    pub fn is_cancelled(&self, generation: u32) -> bool {
        self.cancelled_through()
            .is_some_and(|through| generation <= through)
    }

    /// Registers `canceller` for in-flight work of `generation` until the returned [`Tracked`]
    /// is dropped: fired by a cancel of that generation, whatever its scope. Called at once
    /// when that generation is already cancelled.
    pub fn track(&self, generation: u32, canceller: impl Fn() + Send + 'static) -> Tracked {
        self.track_scoped(generation, None, canceller)
    }

    /// [`Self::track`] for work issued under `scope`: also fired by [`Self::cancel_scope`] of
    /// that scope, which leaves every other registration alone. `None`: exactly [`Self::track`].
    pub fn track_scoped(
        &self,
        generation: u32,
        scope: Option<&str>,
        canceller: impl Fn() + Send + 'static,
    ) -> Tracked {
        let (id, token) = self.register(generation, scope, None, Some(Box::new(canceller)));
        Tracked {
            hook: self.clone(),
            id,
            token,
        }
    }

    /// The token of the request `id` as registered when `run_concurrent` received it (its
    /// generation and scope); poll it to learn whether a generation bump or a scoped cancel
    /// reached the request. `None` for an unknown or already answered id.
    #[must_use]
    pub fn request_token(&self, id: u64) -> Option<CancelToken> {
        self.locked()
            .iter()
            .find(|entry| entry.request == Some(id))
            .map(|entry| CancelToken {
                flag: Arc::clone(&entry.flag),
                generation: entry.generation,
                scope: entry.scope.clone(),
            })
    }

    /// Cancels every registration of a generation `<= generation`, every scope; returns how
    /// many jobs it fired. The registrations one request made count as one job; a
    /// registration made while no request was running counts on its own.
    pub fn cancel_through(&self, generation: u32) -> usize {
        self.0
            .through
            .fetch_max(generation.saturating_add(1), Ordering::AcqRel);
        self.fire_where(|entry| entry.generation <= generation)
    }

    /// Cancels the registrations under `scope`, queued or in flight, whatever their
    /// generation, and bumps nothing; returns how many jobs it fired, counted as in
    /// [`Self::cancel_through`].
    pub fn cancel_scope(&self, scope: &str) -> usize {
        self.fire_where(|entry| entry.scope.as_deref() == Some(scope))
    }

    fn fire_where(&self, pred: impl Fn(&Entry) -> bool) -> usize {
        let fired: Vec<Entry> = {
            let mut in_flight = self.locked();
            let (fired, kept): (Vec<_>, Vec<_>) =
                in_flight.drain(..).partition(|entry| pred(entry));
            *in_flight = kept;
            fired
        };
        let mut jobs = HashSet::new();
        let count = fired
            .iter()
            .filter(|entry| entry.job.is_none_or(|job| jobs.insert(job)))
            .count();
        for entry in fired {
            fire(entry);
        }
        count
    }

    /// Registers the job of `request` (its id when `run_concurrent` makes the registration)
    /// under `generation` and `scope`, returning the registry id and the job's token.
    fn register(
        &self,
        generation: u32,
        scope: Option<&str>,
        request: Option<u64>,
        canceller: Option<Box<dyn Fn() + Send>>,
    ) -> (u32, CancelToken) {
        let id = self.0.next.fetch_add(1, Ordering::Relaxed);
        let flag = Arc::new(AtomicBool::new(false));
        let token = CancelToken {
            flag: Arc::clone(&flag),
            generation,
            scope: scope.map(Arc::from),
        };
        let entry = Entry {
            id,
            generation,
            scope: token.scope.clone(),
            request,
            job: request.or_else(|| *self.running()),
            flag,
            canceller,
        };
        let mut in_flight = self.locked();
        if self.is_cancelled(generation) {
            drop(in_flight);
            fire(entry);
        } else {
            in_flight.push(entry);
        }
        (id, token)
    }

    fn forget_request(&self, id: u64) {
        self.locked().retain(|entry| entry.request != Some(id));
    }

    fn untrack(&self, id: u32) {
        self.locked().retain(|entry| entry.id != id);
    }

    fn running(&self) -> MutexGuard<'_, Option<u64>> {
        self.0.running.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn locked(&self) -> MutexGuard<'_, Vec<Entry>> {
        self.0.in_flight.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Registration of one job with a [`CancelHook`]; dropping it ends the registration.
#[derive(Debug)]
pub struct Tracked {
    hook: CancelHook,
    id: u32,
    token: CancelToken,
}

impl Tracked {
    /// The job's cancellation flag.
    #[must_use]
    pub fn token(&self) -> CancelToken {
        self.token.clone()
    }
}

impl Drop for Tracked {
    fn drop(&mut self) {
        self.hook.untrack(self.id);
    }
}

/// How a service hands the process groups it spawns to the host: [`Self::pgid`] right
/// after a spawn in its own group, [`Self::pgid_clear`] once that group is gone. The host
/// kills every group still registered wherever it kills the service — `close`, a fault, a
/// request deadline, its own drop — so a group outlives none of them, not even a `SIGKILL`
/// of the service. Queueed here by any thread and written by the main loop of
/// [`run_concurrent`], which hands the queue to the dispatch through
/// [`Dispatch::set_notices`]; the synchronous loop never does, so a service that spawns
/// groups runs under `run_concurrent`.
#[derive(Clone)]
pub struct Notices {
    inner: Arc<NoticeInner>,
}

struct NoticeInner {
    queue: Mutex<VecDeque<Value>>,
    wake: Option<OwnedFd>,
}

impl std::fmt::Debug for Notices {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Notices")
            .field(
                "queued",
                &self
                    .inner
                    .queue
                    .lock()
                    .map(|queue| queue.len())
                    .unwrap_or(0),
            )
            .finish()
    }
}

impl Notices {
    fn with_wake(wake: OwnedFd) -> Self {
        Self {
            inner: Arc::new(NoticeInner {
                queue: Mutex::new(VecDeque::new()),
                wake: Some(wake),
            }),
        }
    }

    fn push(&self, notice: Value) {
        self.inner
            .queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_back(notice);
        if let Some(wake) = &self.inner.wake {
            let _ = retry_on_intr(|| rustix::io::write(wake, &[1]));
        }
    }

    /// Takes the queued notices, oldest first.
    fn take(&self) -> Vec<Value> {
        std::mem::take(&mut *self.inner.queue.lock().unwrap_or_else(|e| e.into_inner()))
            .into_iter()
            .collect()
    }

    /// The service spawned the process group `pgid` (its leader's pid).
    pub fn pgid(&self, pgid: u32) {
        self.push(crate::ipc::pgid_notice(pgid));
    }

    /// The process group `pgid` is gone.
    pub fn pgid_clear(&self, pgid: u32) {
        self.push(crate::ipc::pgid_clear_notice(pgid));
    }
}

struct Job {
    request: Request,
    token: CancelToken,
}

type Done = (u64, u32, Result<Answer, WireError>);

/// Serves fd 1 until EOF with one worker thread, so that `cancel` is answered while a long
/// request is still running. Returns the process exit code (0 on clean EOF).
///
/// The main thread reads every frame and is the only writer to the socket. `Op::Cancel` is
/// answered at once and fired through the [`CancelHook`] handed to the dispatch by
/// [`Dispatch::set_cancel_hook`]: without a `scope` it cancels every registration of the
/// request's generations, with one only the registrations under that scope (the request's
/// own `scope` keys it; nothing is bumped). Every other request goes to one lazily spawned
/// worker thread (blocked on its channel while idle: 0 wakeups) whose answer the main thread
/// writes as soon as it arrives; a request whose token was fired while queued is answered
/// `E_CANCELLED` before it starts. The worker exits on EOF. Replies may interleave; the host
/// matches by id. Both loops write a [`started_notice`] before a request is dispatched,
/// which is where the host's request deadline starts. [`Notices`] the dispatch queues from
/// any thread are written by the main thread as soon as they arrive.
pub fn run_concurrent(dispatch: impl Dispatch) -> ExitCode {
    let channel = match stdout_channel(Limits::default()) {
        Ok(channel) => channel,
        Err(error) => {
            let _ = writeln!(
                std::io::stderr(),
                "scode-service: fd 1 is not a socket: {error}"
            );
            return ExitCode::from(EXIT_SOCKET);
        }
    };
    run_concurrent_on(channel, dispatch)
}

/// [`run_concurrent`] on an already-open channel.
pub fn run_concurrent_on(mut channel: Channel, mut dispatch: impl Dispatch) -> ExitCode {
    let hook = CancelHook::default();
    dispatch.set_cancel_hook(hook.clone());
    let (woke, wake) = match wake_pipe() {
        Ok(pair) => pair,
        Err(error) => {
            let _ = writeln!(std::io::stderr(), "scode-service: wake pipe: {error}");
            return ExitCode::from(EXIT_SOCKET);
        }
    };
    let notices = match wake.try_clone() {
        Ok(wake) => Notices::with_wake(wake),
        Err(error) => {
            let _ = writeln!(std::io::stderr(), "scode-service: wake pipe: {error}");
            return ExitCode::from(EXIT_SOCKET);
        }
    };
    dispatch.set_notices(notices.clone());
    let (jobs, pending) = mpsc::channel::<Job>();
    let (done, finished) = mpsc::channel::<Done>();
    let (begun, started) = mpsc::channel::<(u64, u32)>();
    let busy = Arc::new(AtomicBool::new(false));
    let mut worker: Option<std::thread::JoinHandle<()>> = None;
    let socket = match channel.stream().as_fd().try_clone_to_owned() {
        Ok(fd) => fd,
        Err(error) => {
            let _ = writeln!(std::io::stderr(), "scode-service: dup socket: {error}");
            return ExitCode::from(EXIT_SOCKET);
        }
    };
    let mut worker_deps = Some((
        pending,
        done.clone(),
        begun,
        busy.clone(),
        hook.clone(),
        dispatch,
    ));
    loop {
        let mut fds = [
            PollFd::new(&socket, PollFlags::IN),
            PollFd::new(&woke, PollFlags::IN),
        ];
        let ready = match poll(&mut fds, None) {
            Ok(ready) => ready,
            // why: a signal interrupts poll with EINTR even under SA_RESTART; the socket is fine.
            Err(rustix::io::Errno::INTR) => continue,
            Err(error) => {
                let _ = writeln!(std::io::stderr(), "scode-service: poll: {error}");
                return ExitCode::from(EXIT_SOCKET);
            }
        };
        if ready == 0 {
            continue;
        }
        if !fds[1].revents().is_empty() {
            let mut byte = [0u8; 64];
            while matches!(rustix::io::read(&woke, &mut byte), Ok(n) if n == byte.len()) {}
            for notice in notices.take() {
                if channel.send_frame(&Frame::json(notice)).is_err() {
                    return ExitCode::from(EXIT_SOCKET);
                }
            }
            while let Ok((id, generation)) = started.try_recv() {
                if channel
                    .send_frame(&Frame::json(started_notice(id, generation)))
                    .is_err()
                {
                    return ExitCode::from(EXIT_SOCKET);
                }
            }
            while let Ok((id, generation, outcome)) = finished.try_recv() {
                if write_outcome(&channel, id, generation, outcome).is_err() {
                    return ExitCode::from(EXIT_SOCKET);
                }
            }
        }
        if fds[0].revents().is_empty() {
            continue;
        }
        let received = match channel.recv() {
            Ok(Some(received)) => received,
            Ok(None) => {
                drop(jobs);
                if let Some(handle) = worker.take()
                    && !busy.load(Ordering::Acquire)
                {
                    let _ = handle.join();
                }
                return ExitCode::SUCCESS;
            }
            Err(error) => {
                let _ = writeln!(std::io::stderr(), "scode-service: read: {error}");
                return ExitCode::from(EXIT_SOCKET);
            }
        };
        drop(received.fds);
        let RequestParts { id, generation } = RequestParts::of(&received.frame.header);
        let request = match parse_request(received.frame) {
            Ok(request) => request,
            Err(error) => {
                let reply = Reply::error(
                    id,
                    generation,
                    WireError::new(ErrorCode::Parse, error, None),
                );
                if channel.send_frame(&Frame::json(reply.to_header())).is_err() {
                    return ExitCode::from(EXIT_SOCKET);
                }
                continue;
            }
        };
        if request.op == Op::Cancel {
            let through = request
                .params
                .get("gen")
                .and_then(Value::as_u64)
                .map_or(request.generation, |value| {
                    value.min(u64::from(u32::MAX)) as u32
                });
            let fired = match request.params.get("scope").and_then(Value::as_str) {
                Some(scope) => hook.cancel_scope(scope),
                None => hook.cancel_through(through),
            };
            if write_outcome(
                &channel,
                request.id,
                request.generation,
                Ok(Answer::from(json!({ "cancelled": fired }))),
            )
            .is_err()
            {
                return ExitCode::from(EXIT_SOCKET);
            }
            continue;
        }
        if worker.is_none() {
            let (jobs, done, begun, busy, hook, dispatch) =
                worker_deps.take().expect("the worker is spawned once");
            let wake = match wake.as_fd().try_clone_to_owned() {
                Ok(wake) => wake,
                Err(error) => {
                    let _ = writeln!(std::io::stderr(), "scode-service: wake pipe: {error}");
                    return ExitCode::from(EXIT_SOCKET);
                }
            };
            let spawned = std::thread::Builder::new()
                .name("scode-worker".into())
                .spawn(move || worker_loop(jobs, done, begun, wake, busy, hook.clone(), dispatch));
            match spawned {
                Ok(handle) => worker = Some(handle),
                Err(error) => {
                    let _ = writeln!(std::io::stderr(), "scode-service: spawn worker: {error}");
                    return ExitCode::from(EXIT_SOCKET);
                }
            }
        }
        if hook.is_cancelled(request.generation) {
            if write_outcome(
                &channel,
                request.id,
                request.generation,
                Err(cancelled_error("cancelled before start")),
            )
            .is_err()
            {
                return ExitCode::from(EXIT_SOCKET);
            }
            continue;
        }
        let (_entry, token) = hook.register(
            request.generation,
            request.scope.as_deref(),
            Some(request.id),
            None,
        );
        if jobs.send(Job { request, token }).is_err() {
            return ExitCode::from(EXIT_SOCKET);
        }
    }
}

fn worker_loop(
    jobs: Receiver<Job>,
    done: Sender<Done>,
    started: Sender<(u64, u32)>,
    wake: OwnedFd,
    busy: Arc<AtomicBool>,
    hook: CancelHook,
    mut dispatch: impl Dispatch,
) {
    while let Ok(job) = jobs.recv() {
        busy.store(true, Ordering::Release);
        let outcome = if hook.is_cancelled(job.request.generation) {
            Err(cancelled_error("cancelled before start"))
        } else if job.token.is_cancelled() {
            Err(cancelled_error(&format!(
                "cancelled before start: {}",
                job.token.scope().unwrap_or("scope")
            )))
        } else {
            let _ = started.send((job.request.id, job.request.generation));
            let _ = retry_on_intr(|| rustix::io::write(&wake, &[1]));
            *hook.running() = Some(job.request.id);
            let outcome = dispatch_result(&mut dispatch, &job.request);
            *hook.running() = None;
            outcome
        };
        hook.forget_request(job.request.id);
        let _ = done.send((job.request.id, job.request.generation, outcome));
        let _ = retry_on_intr(|| rustix::io::write(&wake, &[1]));
        busy.store(false, Ordering::Release);
    }
}

fn cancelled_error(detail: &str) -> WireError {
    WireError::new(ErrorCode::Cancelled, "cancelled", Some(detail.to_owned()))
}

fn dispatch_result(dispatch: &mut impl Dispatch, request: &Request) -> Result<Answer, WireError> {
    match catch_unwind(AssertUnwindSafe(|| dispatch.call(request))) {
        Ok(Ok(answer)) => Ok(answer),
        Ok(Err(error)) => Err(WireError::from_scode(&error)),
        Err(payload) => Err(WireError::new(
            ErrorCode::Internal,
            "dispatch panicked",
            Some(panic_message(payload.as_ref())),
        )),
    }
}

/// Writes one reply. An error reply is capped ([`WireError::capped`]); an ok reply without
/// pixels moves a result that does not fit the header into the payload
/// ([`Frame::with_json_field`]). When encoding still fails, nothing has been written yet, so
/// the host gets a short `E_UNSUPPORTED "reply too large"` for the same id instead of a
/// dropped reply or a dead service.
fn write_outcome(
    channel: &Channel,
    id: u64,
    generation: u32,
    outcome: Result<Answer, WireError>,
) -> ScodeResult<()> {
    let result = match outcome {
        Err(error) => {
            let summary = format!("{}: {}", error.code, error.message);
            channel
                .send_frame(&Frame::json(
                    Reply::error(id, generation, error.capped()).to_header(),
                ))
                .map_err(|error| (error, summary))
        }
        Ok(answer) => send_answer(channel, id, generation, answer),
    };
    match result {
        Ok(()) => Ok(()),
        // why: encoding fails before any byte is written, so the host still gets exactly one
        // reply for this id, in order, and the service stays alive.
        Err((error, summary)) if matches!(error.code, ErrorCode::Parse) => {
            let _ = writeln!(std::io::stderr(), "scode-service: reply rejected: {error}");
            let detail = head(&format!("{summary} ({error})"), 256);
            channel.send_frame(&Frame::json(
                Reply::error(
                    id,
                    generation,
                    WireError::new(ErrorCode::Unsupported, "reply too large", Some(detail)),
                )
                .to_header(),
            ))
        }
        Err((error, _)) => Err(error),
    }
}

fn send_answer(
    channel: &Channel,
    id: u64,
    generation: u32,
    answer: Answer,
) -> Result<(), (ScodeError, String)> {
    let reply = Reply::ok(id, generation, answer.result, answer.pixels);
    // why: a raw payload is opaque bytes, never the result JSON, so only a reply whose
    // payload is free may move its result into the payload.
    let frame = if answer.pixels.is_some() || !answer.payload.is_empty() {
        Frame {
            header: reply.to_header(),
            payload: answer.payload,
        }
    } else {
        Frame::with_json_field(reply.to_header(), "result", channel.limits())
            .map_err(|error| (error, "ok reply".to_owned()))?
    };
    let fds: Vec<BorrowedFd<'_>> = answer.fds.iter().map(OwnedFd::as_fd).collect();
    channel
        .send(&frame, &fds)
        .map_err(|error| (error, "ok reply".to_owned()))
}

fn head(text: &str, max: usize) -> String {
    let mut end = max.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

fn wake_pipe() -> ScodeResult<(OwnedFd, OwnedFd)> {
    use rustix::pipe::{PipeFlags, pipe_with};
    pipe_with(PipeFlags::CLOEXEC | PipeFlags::NONBLOCK)
        .map_err(|error| ScodeError::new(ErrorCode::Io, format!("pipe: {error}")))
}

/// Serves fd 1 until EOF. Returns the process exit code (0 on clean EOF).
pub fn run(dispatch: impl Dispatch) -> ExitCode {
    run_with(Limits::default(), dispatch)
}

/// [`run`] with explicit limits.
pub fn run_with(limits: Limits, dispatch: impl Dispatch) -> ExitCode {
    let channel = match stdout_channel(limits) {
        Ok(channel) => channel,
        Err(error) => {
            let _ = writeln!(
                std::io::stderr(),
                "scode-service: fd 1 is not a socket: {error}"
            );
            return ExitCode::from(EXIT_SOCKET);
        }
    };
    run_on(channel, dispatch)
}

/// Serves one already-open channel until EOF. `Ok(None)` from the channel ends with code 0.
pub fn run_on(mut channel: Channel, mut dispatch: impl Dispatch) -> ExitCode {
    loop {
        let received = match channel.recv() {
            Ok(Some(received)) => received,
            Ok(None) => return ExitCode::SUCCESS,
            Err(error) => {
                let _ = writeln!(std::io::stderr(), "scode-service: read: {error}");
                return ExitCode::from(EXIT_SOCKET);
            }
        };
        drop(received.fds);
        let RequestParts { id, generation } = RequestParts::of(&received.frame.header);
        let request = match parse_request(received.frame) {
            Ok(request) => request,
            Err(error) => {
                let reply = Reply::error(
                    id,
                    generation,
                    WireError::new(ErrorCode::Parse, error, None),
                );
                if channel.send_frame(&Frame::json(reply.to_header())).is_err() {
                    return ExitCode::from(EXIT_SOCKET);
                }
                continue;
            }
        };
        if channel
            .send_frame(&Frame::json(started_notice(request.id, request.generation)))
            .is_err()
        {
            return ExitCode::from(EXIT_SOCKET);
        }
        let outcome = dispatch_result(&mut dispatch, &request);
        if write_outcome(&channel, request.id, request.generation, outcome).is_err() {
            return ExitCode::from(EXIT_SOCKET);
        }
    }
}

/// `id` and `gen` of a request header, read before anything else so even a malformed request
/// is answered under the right identity.
struct RequestParts {
    id: u64,
    generation: u32,
}

impl RequestParts {
    fn of(header: &Value) -> Self {
        Self {
            id: header.get("id").and_then(Value::as_u64).unwrap_or(0),
            generation: header.get("gen").and_then(Value::as_u64).unwrap_or(0) as u32,
        }
    }
}

/// Dups fd 1 into a [`Channel`] (safe: via [`std::io::stdout`]).
/// The service side of the `scode-ipc/v1` socket: fd 1, duplicated. Fails when fd 1 is not a
/// socket (a pipe or a file would otherwise block `run_concurrent` in `poll` forever).
pub fn stdout_channel(limits: Limits) -> ScodeResult<Channel> {
    let fd = std::io::stdout()
        .as_fd()
        .try_clone_to_owned()
        .map_err(ScodeError::from)?;
    if rustix::fs::fstat(fd.as_fd()).is_ok_and(|stat| {
        rustix::fs::FileType::from_raw_mode(stat.st_mode) != rustix::fs::FileType::Socket
    }) {
        return Err(ScodeError::from(std::io::Error::from(
            rustix::io::Errno::NOTSOCK,
        )));
    }
    Ok(Channel::new(UnixStream::from(fd), limits))
}

/// Dups fd 0 into the read-only document handle.
pub fn document() -> ScodeResult<File> {
    let fd = std::io::stdin()
        .as_fd()
        .try_clone_to_owned()
        .map_err(ScodeError::from)?;
    Ok(File::from(fd))
}

/// Creates a sealed memfd holding `bytes` (write/shrink/grow/seal seals), ready to pass.
pub fn sealed_memfd(name: &str, bytes: &[u8]) -> ScodeResult<OwnedFd> {
    let memfd = MemfdOptions::new()
        .allow_sealing(true)
        .create(name)
        .map_err(|error| ScodeError::new(ErrorCode::Io, format!("memfd_create: {error}")))?;
    memfd
        .as_file()
        .write_all_at(bytes, 0)
        .map_err(ScodeError::from)?;
    let mut seals = SealsHashSet::new();
    seals.insert(FileSeal::SealWrite);
    seals.insert(FileSeal::SealShrink);
    seals.insert(FileSeal::SealGrow);
    seals.insert(FileSeal::SealSeal);
    memfd
        .add_seals(&seals)
        .map_err(|error| ScodeError::new(ErrorCode::Io, format!("memfd seals: {error}")))?;
    Ok(memfd.into_file().into())
}

/// Builds an `shm` answer from raw pixel bytes.
pub fn shm_answer(slot: u64, result: Value, w: u32, h: u32, bytes: Vec<u8>) -> ScodeResult<Answer> {
    let len = (w as u64) * (h as u64) * 4;
    if bytes.len() as u64 != len {
        return Err(ScodeError::new(ErrorCode::Parse, "pixel length mismatch"));
    }
    let fd = sealed_memfd("scode-pixels", &bytes)?;
    Ok(Answer {
        result,
        pixels: Some(PixelSource::Shm(ShmSlot { slot, len })),
        payload: Vec::new(),
        fds: vec![fd],
    })
}

/// Reassembles a request whose params travelled in the payload ([`Frame::with_json_field`])
/// and parses its header as a [`Request`]; `Err` carries the reason to refuse it with.
fn parse_request(mut frame: Frame) -> Result<Request, String> {
    frame
        .reassemble()
        .map_err(|error| format!("request payload: {error}"))?;
    serde_json::from_value(frame.header).map_err(|error| format!("request header: {error}"))
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        (*text).to_owned()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        "non-string panic payload".to_owned()
    }
}

/// Explicit opt-out of the sandbox, for tests and diagnostics only; never passed by the
/// supervisor. A service that honours it must say so in its usage line.
pub const NO_SANDBOX_FLAG: &str = "--no-sandbox";

/// Fail-closed sandbox decision of a service argv. `Err` when neither `--sandbox` nor
/// [`NO_SANDBOX_FLAG`] is present (the service must exit non-zero); `Ok(None)` is the explicit
/// opt-out; otherwise the result of [`sandbox_arg`]. A malformed policy JSON is the caller's
/// to reject (never a default).
pub fn sandbox_choice(args: &[std::ffi::OsString]) -> ScodeResult<Option<Option<String>>> {
    if args.iter().any(|arg| arg == NO_SANDBOX_FLAG) {
        return Ok(None);
    }
    let choice = sandbox_arg(args).ok_or_else(|| {
        ScodeError::new(
            ErrorCode::Permission,
            "refusing to run unsandboxed: pass --sandbox [policy.json]",
        )
        .with_detail("fail closed: no --sandbox flag on the command line")
    })?;
    Ok(Some(choice))
}

/// Parses `--sandbox [policy.json]` out of the service argv. `None` when absent; `Some(None)`
/// means "apply the default policy"; `Some(Some(json))` carries an explicit policy.
pub fn sandbox_arg(args: &[std::ffi::OsString]) -> Option<Option<String>> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--sandbox" {
            let next = iter
                .next()
                .and_then(|value| value.to_str().map(str::to_owned));
            return Some(next.filter(|value| value.starts_with('{')));
        }
    }
    None
}
