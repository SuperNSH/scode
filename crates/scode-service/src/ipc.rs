//! `scode-ipc/v1`: framing ([`frame`]), wire types ([`wire`]) and the socket [`Channel`]
//! with `SCM_RIGHTS` fd passing for sealed pixel slots.

#[path = "frame.rs"]
pub mod frame;
#[path = "wire.rs"]
pub mod wire;

#[cfg(feature = "host")]
#[path = "channel.rs"]
mod channel;

pub use frame::{Frame, FrameCodec, FrameError, Limits, MAX_HEADER, MAX_PAYLOAD, PAYLOAD_JSON};
pub use wire::{
    Delivered, MAX_ERROR_DETAIL, MAX_ERROR_MESSAGE, Notice, Op, PixelHeader, PixelSource, Reply,
    Request, ShmSlot, WireError, as_notice, as_started_notice, pgid_clear_notice, pgid_notice,
    started_notice,
};

#[cfg(feature = "host")]
pub(crate) use channel::retry_on_intr;
#[cfg(feature = "host")]
pub use channel::{Channel, MAX_FDS_PER_FRAME, Received, verify_shm_fd};
