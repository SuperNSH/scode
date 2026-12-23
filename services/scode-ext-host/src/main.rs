//! `scode-ext-host`: the C4 lazy WASM extension host binary.
//!
//! Contract (`docs/ARCHITECTURE-EXTENSIONS.md` §6.3): fd 0 is the read-only stream of `.scx`
//! packages, fd 1 is the `scode-ipc/v1` socket. The sandbox (empty Landlock ruleset + seccomp:
//! no file, no exec, no network) is applied **before reading byte 0**; the process never
//! receives a path and never writes a file; it exits 0 on socket EOF and on its own 2 s after
//! the last active extension is deactivated.
//!
//! `scode-ext-host [--sandbox [policy.json]] [--allow-unsigned] [--limits <json>]`
//!
//! `--limits` overrides the wasmtime budgets (`scode_ext::wasm::Limits` as JSON); the PRD 070 §8
//! defaults apply otherwise. `--allow-unsigned` accepts unsigned packages (tests and local
//! development only; a warning goes to stderr).

#![forbid(unsafe_code)]

use std::ffi::OsString;
use std::process::ExitCode;

use scode_ext_host::service::HostService;
use scode_ext_host::service::{Options, limits_from_args, sandboxed, verifier_from_args};
use scode_proto::ScodeResult;
use scode_service::PlatformSandbox;
use scode_service::child::{self, sandbox_arg};
use scode_service::sandbox::SandboxPolicy;

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let limits = match limits_from_args(&args) {
        Ok(limits) => limits,
        Err(error) => {
            eprintln!("scode-ext-host: {error}");
            return ExitCode::from(2);
        }
    };
    let options = Options {
        verifier: verifier_from_args(&args),
        selftest: sandboxed(&args),
        limits: limits.unwrap_or_default(),
    };
    let policy = policy_of(&args);
    #[cfg(target_os = "linux")]
    let applied: ScodeResult<()> = scode_service::LinuxSandbox.apply(&policy);
    #[cfg(not(target_os = "linux"))]
    let applied: ScodeResult<()> = Err(scode_proto::ScodeError::new(
        scode_proto::ErrorCode::Unsupported,
        "scode-ext-host: no sandbox on this platform; refusing to run unsandboxed",
    ));
    if let Err(error) = applied {
        eprintln!("scode-ext-host: sandbox: {error}");
        return ExitCode::from(2);
    }
    let document = match child::document() {
        Ok(document) => document,
        Err(error) => {
            eprintln!("scode-ext-host: fd 0: {error}");
            return ExitCode::from(2);
        }
    };
    let service = match HostService::with_options(document, options) {
        Ok(service) => service,
        Err(error) => {
            eprintln!("scode-ext-host: {error}");
            return ExitCode::from(2);
        }
    };
    child::run_concurrent(service)
}

fn policy_of(args: &[OsString]) -> SandboxPolicy {
    match sandbox_arg(args) {
        Some(Some(json)) => serde_json::from_str(&json).unwrap_or_else(|error| {
            eprintln!("scode-ext-host: sandbox policy json: {error}");
            std::process::exit(2);
        }),
        _ => SandboxPolicy {
            font_dirs: Vec::new(),
            ..SandboxPolicy::default()
        },
    }
}
