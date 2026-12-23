//! `scode-pdf`: the C3 PDF viewer service behind `scode-ipc/v1`.
//!
//! fd 0 is the read-only document, fd 1 the socket ([`scode_service::child`]). The binary
//! sandboxes itself before reading byte 0, installs `memtag::Counting` as the global allocator
//! and serves [`PdfService`] through [`scode_service::child::run_concurrent`], so `cancel` is
//! answered while a render or a search is still running.
//!
//! Operations (JSON params in, `Answer { result, pixels, payload, fds }` out):
//! - `open { password? }` → page count and sizes, outline, `encrypted`, `info`
//! - `render { page, scale, tile? , shm? }` → straight RGBA8, inline or as a sealed memfd
//! - `cancel { gen }` (handled by the child loop)
//! - `text { page, offset? }` / `select { page, rect }` → per-page text geometry / reading-order text
//! - `find { query, case?, regex?, max?, cursor? }` → paged matches
//! - `outline { offset? }` → the outline tree, paged
//! - `export { pages?, format?, cursor? }` → Markdown or plain text, paged
//! - `status {}` → memory report and thread count; `close {}` → drop the document
//!
//! No bitmap or tile cache lives here: every render produces exactly the pixels asked for.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod export;
pub mod memory;
pub mod open;
pub mod pdfgen;
pub mod render;
pub mod search;
pub mod service;
pub mod text;
pub mod tiles;

pub use service::PdfService;
