//! `scode-archive`: the C3 ZIP browsing service (`scode-ipc/v1`).
//!
//! * [`caps`] — the hard limits and the typed error builders.
//! * [`zip`] — central-directory reader and bounded, budgeted entry reader over a
//!   [`zip::ReadAt`] document (fd 0); adapted from OwlCommander (MIT).
//! * [`listing`] — folder view synthesis, paged `list`, directory `tree`, zip-slip policy.
//! * [`service`] — the [`Dispatch`](scode_service::child::Dispatch) implementation the binary
//!   runs (`open`, `list`, `tree`, `read`, `status`, `close`).
//!
//! Pure Rust, one thread (the main thread), no tokio, `#![forbid(unsafe_code)]`.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod caps;
pub mod listing;
pub mod service;
pub mod zip;
