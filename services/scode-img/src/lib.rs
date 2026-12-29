//! `scode-img` core: header-only inspection, capped decoding, tile planning and the memory
//! watchdog of the C3 image service (`scode-ipc/v1` over fd 0 + fd 1, straight RGBA8).

#![forbid(unsafe_code)]
#![deny(missing_docs)]

#[cfg(test)]
#[global_allocator]
static ALLOC: memtag::Counting = memtag::Counting;

/// Decoding from the full fd, bounded by the decode cap.
pub mod decode;
/// Header-only inspection of fd 0 (≤ 64 KiB): type, dimensions, orientation, completeness.
pub mod header;
/// Caps and the `memtag` watchdog.
pub mod memory;
/// Pure tile planning.
pub mod tiles;
