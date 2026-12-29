//! `scode-ext-host`: the C4 lazy WASM extension host (`docs/ARCHITECTURE-EXTENSIONS.md` §2 row
//! C4, `docs/adr/0005-extension-runtime.md`).
//!
//! * [`document`] — the visible document snapshot `editor-read` is served from.
//! * [`epoch`] — the ticker: the only thread this binary adds (`scode-service`'s loop owns the
//!   main and worker threads). It advances the wasmtime epoch while a call is in flight and
//!   drives the idle-exit countdown; otherwise it sleeps on a condvar.
//! * [`install`] — FD-only `.scx` reading: one self-delimiting container per [`install::read_package`].
//! * [`service`] — the [`Dispatch`](scode_service::child::Dispatch) the binary runs.
//!
//! Pure Rust, `#![forbid(unsafe_code)]`, no tokio (`wasmtime-wasi`'s transitive tokio is never
//! named here), no path authority: the package arrives on fd 0, replies on fd 1.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod document;
pub mod epoch;
pub mod install;
pub mod service;
