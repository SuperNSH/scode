//! `scode-git`: the C3 git panel service (one process per open panel).
//!
//! * [`parse`] — pure parsers of `git` output (porcelain v2, name-status, numstat, log,
//!   for-each-ref, remote), no I/O.
//! * [`model`] — the wire DTOs.
//! * [`git`] — the bounded read-only `git` runner (empty env, 10 s deadline, 64 MiB cap).
//! * [`repo`] — gix open/discover, HEAD, upstream, bare/shallow.
//! * [`status`], [`log`], [`diff`] — the data operations over the CLI.
//! * [`watch`] — one `notify` watcher, 300 ms debounce settled by the `watch` request.
//! * [`service`] — the `scode-ipc/v1` dispatch.
//!
//! 0 polling loops, 0 unbounded caches, `#![forbid(unsafe_code)]`, no tokio, no network.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod diff;
pub mod git;
pub mod log;
pub mod model;
pub mod parse;
pub mod repo;
pub mod service;
pub mod status;
pub mod watch;
