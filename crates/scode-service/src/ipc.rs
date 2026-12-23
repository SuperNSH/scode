//! `scode-ipc/v1`: framing ([`frame`]), wire types ([`wire`]) and the socket [`Channel`]
//! with `SCM_RIGHTS` fd passing for sealed pixel slots.

#[path = "frame.rs"]
pub mod frame;
#[path = "wire.rs"]
pub mod wire;

#[cfg(feature = "host")]
#[path = "channel.rs"]
mod channel;

pub use frame::{Frame, FrameCodec, FrameError, Limits, MAX_HEADER, MAX_PAYLOAD};
pub use wire::{Delivered, Op, PixelHeader, PixelSource, Reply, Request, ShmSlot, WireError};

#[cfg(feature = "host")]
pub use channel::{Channel, MAX_FDS_PER_FRAME, Received, verify_shm_fd};
