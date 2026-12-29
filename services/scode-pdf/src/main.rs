//! The `scode-pdf` binary: sandbox → counting allocator → concurrent child loop.
//!
//! `scode-pdf --sandbox [policy.json]` is the only production form (the supervisor passes the
//! host policy). Without `--sandbox` the binary exits 2 before touching byte 0, and so does a
//! malformed policy; `--no-sandbox` is an explicit test-only opt-out.

#![forbid(unsafe_code)]

use std::ffi::OsString;
use std::io::Write;
use std::process::ExitCode;

use reader_core::memtag;
use scode_pdf::{PdfService, memory};
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use scode_service::child;
use scode_service::{LinuxSandbox, PlatformSandbox, SandboxPolicy};

#[global_allocator]
static ALLOC: memtag::Counting = memtag::Counting;

const EXIT_SANDBOX: u8 = 2;

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().collect();
    let policy = match policy_of(&args) {
        Ok(policy) => policy,
        Err(error) => {
            let _ = writeln!(std::io::stderr(), "scode-pdf: {error}");
            return ExitCode::from(EXIT_SANDBOX);
        }
    };
    if let Some(policy) = &policy
        && let Err(error) = LinuxSandbox.apply(policy)
    {
        let _ = writeln!(std::io::stderr(), "scode-pdf: {error}");
        return ExitCode::from(EXIT_SANDBOX);
    }
    memory::install_budgets();
    child::run_concurrent(PdfService::new())
}

/// `None` only for the explicit `--no-sandbox` opt-out; `--sandbox` without a JSON policy is
/// the empty-rules policy; a policy that does not parse is an error.
fn policy_of(args: &[OsString]) -> ScodeResult<Option<SandboxPolicy>> {
    match child::sandbox_choice(args)? {
        None => Ok(None),
        Some(None) => Ok(Some(SandboxPolicy {
            font_dirs: Vec::new(),
            ..SandboxPolicy::default()
        })),
        Some(Some(json)) => Ok(Some(serde_json::from_str(&json).map_err(|error| {
            ScodeError::new(ErrorCode::Parse, format!("sandbox policy json: {error}"))
        })?)),
    }
}
