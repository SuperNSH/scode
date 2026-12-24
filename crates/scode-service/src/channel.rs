use std::io::{Read, Write};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::sync::Mutex;

use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags,
};
use scode_proto::{ErrorCode, ScodeError, ScodeResult};

use super::frame::{Frame, FrameCodec, FrameError, Limits, PREFIX_LEN};

/// Maximum number of fds accepted on one frame. The receive control buffer fits exactly this
/// many (the kernel closes the rest of a larger message); fds accumulated over a split prefix
/// beyond it are a protocol violation (`E_PARSE`) and are closed.
pub const MAX_FDS_PER_FRAME: usize = 8;

/// `CMSG_SPACE` for exactly [`MAX_FDS_PER_FRAME`] fds, without the alignment slack
/// `rustix::cmsg_space!` adds (a larger control buffer lets the kernel deliver more).
const CONTROL_SPACE: usize = rustix::cmsg_aligned_space!(ScmRights(MAX_FDS_PER_FRAME));

/// The control buffer, declared with the `cmsghdr` alignment so rustix trims nothing.
#[repr(align(8))]
struct Control([MaybeUninit<u8>; CONTROL_SPACE]);

impl Control {
    fn new() -> Self {
        Self([MaybeUninit::uninit(); CONTROL_SPACE])
    }
}

const _: () = assert!(std::mem::align_of::<usize>() <= 8);
const _: () = assert!(CONTROL_SPACE >= MAX_FDS_PER_FRAME * 4);

/// One received frame plus the fds that arrived with it.
#[derive(Debug)]
pub struct Received {
    /// The frame.
    pub frame: Frame,
    /// File descriptors passed via `SCM_RIGHTS` with this frame.
    pub fds: Vec<OwnedFd>,
}

/// A framed, bidirectional `scode-ipc/v1` connection over a `UnixStream`.
///
/// Both ends are symmetric: requests flow host → service, replies service → host, each as
/// one frame. fds travel attached to the frame's length prefix, so a received fd always
/// belongs to the frame whose prefix it arrived with.
pub struct Channel {
    stream: UnixStream,
    limits: Limits,
    writer: Mutex<()>,
}

impl Channel {
    /// Wraps a stream.
    #[must_use]
    pub const fn new(stream: UnixStream, limits: Limits) -> Self {
        Self {
            stream,
            limits,
            writer: Mutex::new(()),
        }
    }

    /// Creates a connected pair.
    pub fn pair(limits: Limits) -> ScodeResult<(Self, Self)> {
        let (a, b) = UnixStream::pair()?;
        Ok((Self::new(a, limits), Self::new(b, limits)))
    }

    /// Size limits in force.
    #[must_use]
    pub const fn limits(&self) -> &Limits {
        &self.limits
    }

    /// The underlying stream.
    #[must_use]
    pub const fn stream(&self) -> &UnixStream {
        &self.stream
    }

    /// Writes one frame, passing `fds` to the peer with it. Fails closed on contract errors.
    pub fn send(&self, frame: &Frame, fds: &[BorrowedFd<'_>]) -> ScodeResult<()> {
        let (prefix, header_text) = FrameCodec::encode(frame, &self.limits)?;
        let _guard = self.writer.lock().map_err(|_| poisoned())?;
        if fds.is_empty() {
            (&self.stream).write_all(&prefix)?;
            return FrameCodec::write_body(&mut &self.stream, &header_text, &frame.payload)
                .map_err(ScodeError::from);
        }
        if fds.len() > MAX_FDS_PER_FRAME {
            return Err(ScodeError::new(
                ErrorCode::Permission,
                format!("at most {MAX_FDS_PER_FRAME} fds per frame"),
            ));
        }
        let mut control = Control::new();
        let mut control = SendAncillaryBuffer::new(&mut control.0);
        if !control.push(SendAncillaryMessage::ScmRights(fds)) {
            return Err(ScodeError::internal("ancillary buffer too small"));
        }
        let sent = retry_on_intr(|| {
            rustix::net::sendmsg(
                self.stream.as_fd(),
                &[std::io::IoSlice::new(&prefix)],
                &mut control,
                SendFlags::empty(),
            )
        })
        .map_err(std::io::Error::from)?;
        if sent != PREFIX_LEN {
            return Err(ScodeError::new(
                ErrorCode::Io,
                format!("short prefix write: {sent}/{PREFIX_LEN}"),
            ));
        }
        FrameCodec::write_body(&mut &self.stream, &header_text, &frame.payload)
            .map_err(ScodeError::from)
    }

    /// Writes one frame without fds.
    pub fn send_frame(&self, frame: &Frame) -> ScodeResult<()> {
        self.send(frame, &[])
    }

    /// Writes one small frame only if it goes out whole and at once: never waits for the
    /// writer lock or for room in the socket (`MSG_DONTWAIT`). A frame that fits one socket
    /// buffer chunk is either written completely or not at all, so the stream stays framed.
    /// `Ok(false)`: another write is in progress or the socket is full; nothing was written.
    pub fn try_send_frame(&self, frame: &Frame) -> ScodeResult<bool> {
        let (prefix, header_text) = FrameCodec::encode(frame, &self.limits)?;
        let Ok(_guard) = self.writer.try_lock() else {
            return Ok(false);
        };
        let mut bytes = Vec::with_capacity(PREFIX_LEN + header_text.len() + frame.payload.len());
        bytes.extend_from_slice(&prefix);
        bytes.extend_from_slice(header_text.as_bytes());
        bytes.extend_from_slice(&frame.payload);
        let sent = retry_on_intr(|| {
            rustix::net::sendmsg(
                self.stream.as_fd(),
                &[std::io::IoSlice::new(&bytes)],
                &mut SendAncillaryBuffer::new(&mut []),
                SendFlags::DONTWAIT | SendFlags::NOSIGNAL,
            )
        });
        match sent {
            Ok(sent) if sent == bytes.len() => Ok(true),
            Ok(sent) => Err(ScodeError::new(
                ErrorCode::Io,
                format!("short non-blocking write: {sent}/{}", bytes.len()),
            )),
            Err(rustix::io::Errno::AGAIN) => Ok(false),
            Err(error) => Err(std::io::Error::from(error).into()),
        }
    }

    /// Signals the peer that no more frames will be written (the peer reads EOF afterwards).
    pub fn shutdown_write(&self) -> ScodeResult<()> {
        self.stream.shutdown(std::net::Shutdown::Write)?;
        Ok(())
    }

    /// Shuts the read side down: a reader blocked in [`Self::recv`] on another thread wakes at
    /// once (a frame boundary reads as EOF, a partial frame as `eof inside frame`) even when a
    /// grandchild still holds the peer's end of the socket open.
    pub fn shutdown_read(&self) -> ScodeResult<()> {
        self.stream.shutdown(std::net::Shutdown::Read)?;
        Ok(())
    }

    /// Blocks until the next frame arrives. `Ok(None)` is a clean end of stream at a frame
    /// boundary; anything else is a typed error.
    pub fn recv(&mut self) -> ScodeResult<Option<Received>> {
        let mut prefix = [0u8; PREFIX_LEN];
        let mut fds = Vec::new();
        let mut filled = 0;
        while filled < PREFIX_LEN {
            match self.recv_prefix_chunk(&mut prefix[filled..], &mut fds) {
                Ok(0) if filled == 0 => return Ok(None),
                Ok(0) => return Err(FrameError::Parse("eof inside frame".into()).into()),
                Ok(n) => filled += n,
                Err(error) => return Err(error),
            }
            if fds.len() > MAX_FDS_PER_FRAME {
                return Err(FrameError::Parse(format!(
                    "more than {MAX_FDS_PER_FRAME} fds attached to one frame"
                ))
                .into());
            }
        }
        let header_len = u32::from_le_bytes([prefix[0], prefix[1], prefix[2], prefix[3]]);
        let payload_len = u32::from_le_bytes([prefix[4], prefix[5], prefix[6], prefix[7]]);
        let frame = Self::read_body(&mut self.stream, header_len, payload_len, &self.limits)?;
        Ok(Some(Received { frame, fds }))
    }

    /// Receives the next frame that is not a notice ([`super::wire::Notice`]: `started`
    /// serves the supervisor's deadline, `pgid`/`pgid_clear` its process-group tracking; a
    /// host that reads replies itself has no use for either). `Ok(None)` on clean EOF.
    pub fn recv_reply(&mut self) -> ScodeResult<Option<Received>> {
        loop {
            let Some(received) = self.recv()? else {
                return Ok(None);
            };
            if super::wire::as_notice(&received.frame.header).is_none() {
                return Ok(Some(received));
            }
        }
    }

    fn recv_prefix_chunk(&mut self, buf: &mut [u8], fds: &mut Vec<OwnedFd>) -> ScodeResult<usize> {
        let mut control = Control::new();
        let mut control = RecvAncillaryBuffer::new(&mut control.0);
        let msg = retry_on_intr(|| {
            rustix::net::recvmsg(
                self.stream.as_fd(),
                &mut [std::io::IoSliceMut::new(buf)],
                &mut control,
                // why: fds a service hands over must not outlive the host's exec boundary.
                RecvFlags::CMSG_CLOEXEC,
            )
        })
        .map_err(std::io::Error::from)?;
        for message in control.drain() {
            if let RecvAncillaryMessage::ScmRights(received) = message {
                fds.extend(received);
            }
        }
        Ok(msg.bytes)
    }

    /// Reads header and payload after a prefix was consumed, validating lengths first.
    pub fn read_body(
        reader: &mut impl Read,
        header_len: u32,
        payload_len: u32,
        limits: &Limits,
    ) -> ScodeResult<Frame> {
        super::frame::check_lengths(header_len, payload_len, limits)?;
        let mut header_bytes = vec![0u8; header_len as usize];
        super::frame::read_exact(reader, &mut header_bytes)?;
        let mut payload = vec![0u8; payload_len as usize];
        super::frame::read_exact(reader, &mut payload)?;
        let header = super::frame::parse_header(&header_bytes)?;
        super::wire::check_pixel_contract(&header, payload_len).map_err(FrameError::Parse)?;
        Ok(Frame { header, payload })
    }
}

/// `F_SEAL_SEAL | F_SEAL_SHRINK | F_SEAL_GROW | F_SEAL_WRITE`: the seals a shm slot must carry.
// why: rustix 1.1.6 returns a flags value from `fcntl_get_seals` but does not re-export its
// `SealFlags` type, so the mask is the stable UAPI value instead of a named constant.
const REQUIRED_SEALS: u32 = 0x1 | 0x2 | 0x4 | 0x8;

/// Checks that `fd` is the sealed memfd a `shm` reply promises before it is handed to a
/// caller: a regular file with no links (`st_nlink == 0`), exactly `len` bytes, and
/// [`REQUIRED_SEALS`]. `Err` is an `E_PARSE` naming the first failed check; the caller drops
/// the fd and treats the frame as a protocol violation.
pub fn verify_shm_fd(fd: BorrowedFd, len: u64) -> ScodeResult<()> {
    let not = |what: &str| ScodeError::new(ErrorCode::Parse, format!("shm slot {what}"));
    let stat = rustix::fs::fstat(fd).map_err(|_| not("cannot be fstat-ed"))?;
    if rustix::fs::FileType::from_raw_mode(stat.st_mode) != rustix::fs::FileType::RegularFile {
        return Err(not("is not a regular file"));
    }
    if stat.st_nlink != 0 {
        return Err(not("is a linked file"));
    }
    let size = u64::try_from(stat.st_size).unwrap_or(u64::MAX);
    if size != len {
        return Err(not(&format!("is {size} bytes, header says {len}")));
    }
    let seals = rustix::fs::fcntl_get_seals(fd).map_err(|_| not("has no seals (not a memfd)"))?;
    if seals.bits() & REQUIRED_SEALS != REQUIRED_SEALS {
        return Err(not("lacks a seal (seal/shrink/grow/write)"));
    }
    Ok(())
}

fn poisoned() -> ScodeError {
    ScodeError::internal("channel writer lock poisoned")
}

/// Runs a socket call again when a signal interrupts it: `EINTR` means nothing was
/// transferred, so the retry neither duplicates nor loses a frame.
pub(crate) fn retry_on_intr<T>(
    mut call: impl FnMut() -> rustix::io::Result<T>,
) -> rustix::io::Result<T> {
    loop {
        match call() {
            Err(rustix::io::Errno::INTR) => continue,
            other => return other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::verify_shm_fd;
    use memfd::{FileSeal, MemfdOptions, SealsHashSet};
    use scode_proto::ErrorCode;
    use std::os::fd::AsFd;

    fn reason(fd: impl AsFd, len: u64) -> String {
        let error = verify_shm_fd(fd.as_fd(), len).expect_err("accepted");
        assert_eq!(error.code, ErrorCode::Parse, "{error:?}");
        error.message
    }

    #[test]
    fn recv_reply_skips_every_notice() {
        use crate::ipc::{Channel, Frame};
        let (host, mut service) = Channel::pair(crate::ipc::Limits::default()).unwrap();
        for header in [
            super::super::wire::started_notice(1, 0),
            super::super::wire::pgid_notice(4242),
            super::super::wire::pgid_clear_notice(4242),
            serde_json::json!({"id": 1, "gen": 0, "ok": true, "result": {"a": 1}}),
        ] {
            host.send_frame(&Frame::json(header)).unwrap();
        }
        host.shutdown_write().unwrap();
        let received = service.recv_reply().unwrap().expect("reply");
        assert_eq!(received.frame.header["id"], 1);
        assert!(service.recv_reply().unwrap().is_none());
    }

    #[test]
    fn sealed_memfd_of_the_announced_length_passes() {
        let fd = crate::child::sealed_memfd("verify", &[7; 48]).unwrap();
        assert_eq!(verify_shm_fd(fd.as_fd(), 48).map(|_| ()), Ok(()));
        assert!(reason(&fd, 47).contains("is 48 bytes, header says 47"));
    }

    #[test]
    fn unsealed_or_partially_sealed_memfd_is_refused() {
        let unsealed = MemfdOptions::new()
            .create("verify-unsealed")
            .unwrap()
            .into_file();
        assert!(reason(&unsealed, 0).contains("lacks a seal"));
        let partial = MemfdOptions::new()
            .allow_sealing(true)
            .create("verify-partial")
            .unwrap();
        let mut seals = SealsHashSet::new();
        seals.insert(FileSeal::SealWrite);
        seals.insert(FileSeal::SealShrink);
        seals.insert(FileSeal::SealGrow);
        partial.add_seals(&seals).unwrap();
        let partial = partial.into_file();
        assert!(reason(&partial, 0).contains("lacks a seal"));
    }

    #[test]
    fn pipe_and_linked_file_are_refused() {
        let (read, _write) = rustix::pipe::pipe().unwrap();
        assert!(reason(&read, 0).contains("not a regular file"));
        let dir = tempfile::tempdir().unwrap();
        let linked = std::fs::File::create(dir.path().join("linked")).unwrap();
        assert!(reason(&linked, 0).contains("linked file"));
    }
}
