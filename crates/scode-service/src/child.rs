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

use memfd::{FileSeal, MemfdOptions, SealsHashSet};
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use serde_json::Value;

use crate::ipc::{Channel, Frame, Limits, PixelSource, Reply, Request, ShmSlot, WireError};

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

/// Request handler of a service.
pub trait Dispatch: Send + 'static {
    /// Answers one request. Errors become structured `error` replies with the same id.
    fn call(&mut self, request: &Request) -> ScodeResult<Answer>;
}

impl<F> Dispatch for F
where
    F: FnMut(&Request) -> ScodeResult<Answer> + Send + 'static,
{
    fn call(&mut self, request: &Request) -> ScodeResult<Answer> {
        self(request)
    }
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
pub fn stdout_channel(limits: Limits) -> ScodeResult<Channel> {
    let fd = std::io::stdout()
        .as_fd()
        .try_clone_to_owned()
        .map_err(ScodeError::from)?;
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
