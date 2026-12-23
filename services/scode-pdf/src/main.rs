//! The `scode-pdf` binary: sandbox → counting allocator → concurrent child loop.

#![forbid(unsafe_code)]

use std::ffi::OsString;
use std::io::Write;
use std::process::ExitCode;

use reader_core::memtag;
use scode_pdf::{PdfService, memory};
use scode_service::child::{self, sandbox_arg};
use scode_service::{LinuxSandbox, PlatformSandbox, SandboxPolicy};

#[global_allocator]
static ALLOC: memtag::Counting = memtag::Counting;

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().collect();
    if let Some(policy) = sandbox_arg(&args) {
        let policy = match policy {
            Some(json) => serde_json::from_str::<SandboxPolicy>(&json).unwrap_or_default(),
            None => SandboxPolicy {
                font_dirs: Vec::new(),
                ..SandboxPolicy::default()
            },
        };
        if let Err(error) = LinuxSandbox.apply(&policy) {
            let _ = writeln!(std::io::stderr(), "scode-pdf: {error}");
            return ExitCode::FAILURE;
        }
    }
    memory::install_budgets();
    child::run_concurrent(PdfService::new())
}
