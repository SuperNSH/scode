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
        let sent = rustix::net::sendmsg(
            self.stream.as_fd(),
            &[std::io::IoSlice::new(&prefix)],
            &mut control,
            SendFlags::empty(),
        )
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

    /// Signals the peer that no more frames will be written (the peer reads EOF afterwards).
    pub fn shutdown_write(&self) -> ScodeResult<()> {
        self.stream.shutdown(std::net::Shutdown::Write)?;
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

    fn recv_prefix_chunk(&mut self, buf: &mut [u8], fds: &mut Vec<OwnedFd>) -> ScodeResult<usize> {
        let mut control = Control::new();
        let mut control = RecvAncillaryBuffer::new(&mut control.0);
        let msg = rustix::net::recvmsg(
            self.stream.as_fd(),
            &mut [std::io::IoSliceMut::new(buf)],
            &mut control,
            RecvFlags::empty(),
        )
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

fn poisoned() -> ScodeError {
    ScodeError::internal("channel writer lock poisoned")
}
