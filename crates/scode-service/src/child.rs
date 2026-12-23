//! Service-side loop: every C3 service binary runs [`run`] on fd 1.
//!
//! Child contract (documented in `docs/ARCHITECTURE-EXTENSIONS.md` §6.3): fd 0 is the
//! read-only document, fd 1 is the socket (requests in, replies out), there is no path. The
//! binary applies its sandbox before reading byte 0 and exits 0 on EOF.

use std::fs::File;
use std::io::Write;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::fs::FileExt;
use std::os::unix::net::UnixStream;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use memfd::{FileSeal, MemfdOptions, SealsHashSet};
use rustix::event::{PollFd, PollFlags, poll};
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use serde_json::{Value, json};

use crate::ipc::{Channel, Frame, Limits, Op, PixelSource, Reply, Request, ShmSlot, WireError};

/// Request handler of a service.
pub trait Dispatch: Send + 'static {
    /// Answers one request. Errors become structured `error` replies with the same id.
    fn call(&mut self, request: &Request) -> ScodeResult<Answer>;

    /// Hands over the hook [`run_concurrent`] cancels through; called once, before the first
    /// request. A dispatch that renders registers each in-flight cancellation here.
    fn set_cancel_hook(&mut self, _hook: CancelHook) {}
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
/// `cancel { gen }` marks every generation `<= gen` cancelled and fires the cancellers of the
/// work in flight for them; the worker asks again before it starts a request.
#[derive(Clone, Default)]
pub struct CancelHook(Arc<HookInner>);

/// An in-flight job's registration: its generation, its unique id and its canceller.
type InFlight = (u32, u32, Box<dyn Fn() + Send>);

#[derive(Default)]
struct HookInner {
    /// Cancelled through generation `through - 1`; `0` means nothing was cancelled yet.
    through: AtomicU32,
    next: AtomicU32,
    in_flight: Mutex<Vec<InFlight>>,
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
    /// is dropped. It is called at once when that generation is already cancelled.
    pub fn track(&self, generation: u32, canceller: impl Fn() + Send + 'static) -> Tracked {
        let id = self.0.next.fetch_add(1, Ordering::Relaxed);
        let mut in_flight = self.0.in_flight.lock().unwrap_or_else(|e| e.into_inner());
        if self.is_cancelled(generation) {
            drop(in_flight);
            canceller();
        } else {
            in_flight.push((generation, id, Box::new(canceller)));
        }
        Tracked {
            hook: self.clone(),
            id,
        }
    }

    /// Cancels every generation `<= generation`; returns how many in-flight jobs it fired.
    pub fn cancel_through(&self, generation: u32) -> usize {
        self.0
            .through
            .fetch_max(generation.saturating_add(1), Ordering::AcqRel);
        let fired: Vec<Box<dyn Fn() + Send>> = {
            let mut in_flight = self.0.in_flight.lock().unwrap_or_else(|e| e.into_inner());
            let (fired, kept): (Vec<_>, Vec<_>) = in_flight
                .drain(..)
                .partition(|(job_gen, _, _)| *job_gen <= generation);
            *in_flight = kept;
            fired.into_iter().map(|(_, _, f)| f).collect()
        };
        let count = fired.len();
        for canceller in fired {
            canceller();
        }
        count
    }

    fn untrack(&self, id: u32) {
        self.0
            .in_flight
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(_, tracked, _)| *tracked != id);
    }
}

/// Registration of one in-flight job with a [`CancelHook`]; dropping it ends the registration.
#[derive(Debug)]
pub struct Tracked {
    hook: CancelHook,
    id: u32,
}

impl Drop for Tracked {
    fn drop(&mut self) {
        self.hook.untrack(self.id);
    }
}

struct Job {
    request: Request,
}

type Done = (u64, u32, Result<Answer, WireError>);

/// Serves fd 1 until EOF with one worker thread, so that `cancel` is answered while a long
/// request is still running. Returns the process exit code (0 on clean EOF).
///
/// The main thread reads every frame and is the only writer to the socket. `Op::Cancel` is
/// answered at once and fired through the [`CancelHook`] handed to the dispatch by
/// [`Dispatch::set_cancel_hook`]; every other request goes to one lazily spawned worker thread
/// (blocked on its channel while idle: 0 wakeups) whose answer the main thread writes as soon
/// as it arrives. The worker exits on EOF. Replies may interleave; the host matches by id.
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
    let (jobs, pending) = mpsc::channel::<Job>();
    let (done, finished) = mpsc::channel::<Done>();
    let busy = Arc::new(AtomicBool::new(false));
    let mut worker: Option<std::thread::JoinHandle<()>> = None;
    let socket = match channel.stream().as_fd().try_clone_to_owned() {
        Ok(fd) => fd,
        Err(error) => {
            let _ = writeln!(std::io::stderr(), "scode-service: dup socket: {error}");
            return ExitCode::from(EXIT_SOCKET);
        }
    };
    let mut worker_deps = Some((pending, done.clone(), busy.clone(), hook.clone(), dispatch));
    loop {
        let mut fds = [
            PollFd::new(&socket, PollFlags::IN),
            PollFd::new(&woke, PollFlags::IN),
        ];
        let ready = match poll(&mut fds, None) {
            Ok(ready) => ready,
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
        let id = received
            .frame
            .header
            .get("id")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let generation = received
            .frame
            .header
            .get("gen")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32;
        let request: Request = match serde_json::from_value(received.frame.header) {
            Ok(request) => request,
            Err(error) => {
                let reply = Reply::error(
                    id,
                    generation,
                    WireError::new(ErrorCode::Parse, format!("request header: {error}"), None),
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
            let fired = hook.cancel_through(through);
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
            let (jobs, done, busy, hook, dispatch) =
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
                .spawn(move || worker_loop(jobs, done, wake, busy, hook.clone(), dispatch));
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
        if jobs.send(Job { request }).is_err() {
            return ExitCode::from(EXIT_SOCKET);
        }
    }
}

fn worker_loop(
    jobs: Receiver<Job>,
    done: Sender<Done>,
    wake: OwnedFd,
    busy: Arc<AtomicBool>,
    hook: CancelHook,
    mut dispatch: impl Dispatch,
) {
    while let Ok(job) = jobs.recv() {
        busy.store(true, Ordering::Release);
        let outcome = if hook.is_cancelled(job.request.generation) {
            Err(cancelled_error("cancelled before start"))
        } else {
            match catch_unwind(AssertUnwindSafe(|| dispatch.call(&job.request))) {
                Ok(Ok(answer)) => Ok(answer),
                Ok(Err(error)) => Err(WireError::from_scode(&error)),
                Err(payload) => Err(WireError::new(
                    ErrorCode::Internal,
                    "dispatch panicked",
                    Some(panic_message(payload.as_ref())),
                )),
            }
        };
        let _ = done.send((job.request.id, job.request.generation, outcome));
        let _ = rustix::io::write(&wake, &[1]);
        busy.store(false, Ordering::Release);
    }
}

fn cancelled_error(detail: &str) -> WireError {
    WireError::new(ErrorCode::Cancelled, "cancelled", Some(detail.to_owned()))
}

fn write_outcome(
    channel: &Channel,
    id: u64,
    generation: u32,
    outcome: Result<Answer, WireError>,
) -> ScodeResult<()> {
    match outcome {
        Err(error) => channel.send_frame(&Frame::json(
            Reply::error(id, generation, error).to_header(),
        )),
        Ok(answer) => {
            let reply = Reply::ok(id, generation, answer.result, answer.pixels);
            let fds: Vec<BorrowedFd<'_>> = answer.fds.iter().map(OwnedFd::as_fd).collect();
            let frame = Frame {
                header: reply.to_header(),
                payload: answer.payload,
            };
            match channel.send(&frame, &fds) {
                Ok(()) => Ok(()),
                Err(error) if matches!(error.code, ErrorCode::Parse) => {
                    let _ = writeln!(std::io::stderr(), "scode-service: reply rejected: {error}");
                    Ok(())
                }
                Err(error) => Err(error),
            }
        }
    }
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
        let header = &received.frame.header;
        let id = header.get("id").and_then(Value::as_u64).unwrap_or(0);
        let generation = header.get("gen").and_then(Value::as_u64).unwrap_or(0) as u32;
        let request: Request = match serde_json::from_value(header.clone()) {
            Ok(request) => request,
            Err(error) => {
                let reply = Reply::error(
                    id,
                    generation,
                    WireError::new(ErrorCode::Parse, format!("request header: {error}"), None),
                );
                if send_reply(&channel, id, generation, reply, &[], &[]).is_err() {
                    return ExitCode::from(EXIT_SOCKET);
                }
                continue;
            }
        };
        let outcome = catch_unwind(AssertUnwindSafe(|| dispatch.call(&request)));
        let answer = match outcome {
            Ok(Ok(answer)) => answer,
            Ok(Err(error)) => {
                let reply = Reply::error(
                    request.id,
                    request.generation,
                    WireError::from_scode(&error),
                );
                if send_reply(&channel, request.id, request.generation, reply, &[], &[]).is_err() {
                    return ExitCode::from(EXIT_SOCKET);
                }
                continue;
            }
            Err(payload) => {
                let message = panic_message(payload.as_ref());
                let reply = Reply::error(
                    request.id,
                    request.generation,
                    WireError::new(ErrorCode::Internal, "dispatch panicked", Some(message)),
                );
                if send_reply(&channel, request.id, request.generation, reply, &[], &[]).is_err() {
                    return ExitCode::from(EXIT_SOCKET);
                }
                continue;
            }
        };
        let reply = Reply::ok(request.id, request.generation, answer.result, answer.pixels);
        let fds: Vec<BorrowedFd<'_>> = answer.fds.iter().map(OwnedFd::as_fd).collect();
        let frame = Frame {
            header: reply.to_header(),
            payload: answer.payload,
        };
        if let Err(error) = channel.send(&frame, &fds) {
            if !matches!(error.code, ErrorCode::Parse) {
                return ExitCode::from(EXIT_SOCKET);
            }
            let _ = writeln!(std::io::stderr(), "scode-service: reply rejected: {error}");
        }
    }
}

fn send_reply(
    channel: &Channel,
    id: u64,
    generation: u32,
    reply: Reply,
    payload: &[u8],
    fds: &[BorrowedFd<'_>],
) -> ScodeResult<()> {
    debug_assert_eq!(reply.id(), id);
    debug_assert_eq!(reply.generation(), generation);
    let frame = Frame {
        header: reply.to_header(),
        payload: payload.to_vec(),
    };
    channel.send(&frame, fds)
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
