//! `scode-service`: host side of scode's Class C3 sidecar services.
//!
//! * [`ipc`] — the `scode-ipc/v1` frame codec, wire types and the fd-passing [`ipc::Channel`].
//! * [`child`] — the service-side loop every service binary runs (`child::run`, or
//!   `child::run_concurrent` when `cancel` must be answered while a request is still running).
//! * [`supervisor`] — `ProcessSupervisor`: spawn, request/reply matching, generation cancel,
//!   sticky quarantine, hide/show timer, zero idle threads.
//! * [`locator`] — `ServiceLocator` for bundled and data-dir service bundles.
//! * [`sandbox`] — `PlatformSandbox` trait and `SandboxPolicy`; the Linux implementation lives in
//!   [`sandbox::linux`].
//! * [`cgroup`] — per-service `MemoryMax` through a `systemd-run --user --scope` (best effort, honest status).
//!
//! Pure Rust, std threads + parking_lot, no tokio, `#![forbid(unsafe_code)]`.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod ipc;

#[cfg(feature = "host")]
pub mod cgroup;
#[cfg(feature = "host")]
pub mod child;
#[cfg(feature = "host")]
pub mod locator;
#[cfg(feature = "host")]
pub mod supervisor;

pub mod sandbox;

#[cfg(all(feature = "sandbox", target_os = "linux"))]
pub use sandbox::linux::LinuxSandbox;
pub use sandbox::{PlatformSandbox, SandboxPolicy};
