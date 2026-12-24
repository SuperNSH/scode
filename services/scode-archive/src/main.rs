//! `scode-archive`: the C3 ZIP browsing service binary.
//!
//! Contract (`docs/ARCHITECTURE-EXTENSIONS.md` §6.3): fd 0 is the read-only archive, fd 1 is
//! the `scode-ipc/v1` socket. The process applies its sandbox (seccomp + Landlock, no
//! readable path) **before reading byte 0**, never receives a path, never writes, and exits
//! 0 on socket EOF. Every operation is bounded, so the synchronous loop is enough.
//!
//! `scode-archive [--sandbox [policy.json]]` — without a policy the empty-rules policy is
//! used (the supervisor passes its own JSON).

#![forbid(unsafe_code)]

use std::ffi::OsString;
use std::process::ExitCode;

use scode_archive::service::ArchiveService;
use scode_service::PlatformSandbox;
use scode_service::child::{self, sandbox_arg};
use scode_service::sandbox::SandboxPolicy;

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let policy = policy_of(&args);
    #[cfg(target_os = "linux")]
    let applied = scode_service::LinuxSandbox.apply(&policy);
    #[cfg(not(target_os = "linux"))]
    let applied: scode_proto::ScodeResult<()> = Err(scode_proto::ScodeError::new(
        scode_proto::ErrorCode::Unsupported,
        "scode-archive: no sandbox on this platform; refusing to run unsandboxed",
    ));
    if let Err(error) = applied {
        eprintln!("scode-archive: sandbox: {error}");
        return ExitCode::from(2);
    }
    child::run(ArchiveService::new())
}

fn policy_of(args: &[OsString]) -> SandboxPolicy {
    match sandbox_arg(args) {
        Some(Some(json)) => serde_json::from_str(&json).unwrap_or_else(|error| {
            eprintln!("scode-archive: sandbox policy json: {error}");
            std::process::exit(2);
        }),
        _ => SandboxPolicy {
            font_dirs: Vec::new(),
            ..SandboxPolicy::default()
        },
    }
}
