//! `scode-git`: the C3 git panel service binary.
//!
//! Contract (`docs/ARCHITECTURE-EXTENSIONS.md` §2 C3, §6.2): fd 1 is the `scode-ipc/v1`
//! socket; the document fd 0 is the repository root directory (the supervisor's quarantine
//! key), the path arrives in `open { root }`. No self-sandbox: the service execs `git`
//! (`why:` in [`scode_git::git`]); containment is the supervisor's process group, deadline and
//! quarantine. Exits 2 on `--sandbox` (never sandboxed; launch with `Launch::new_unsandboxed`), 0 on socket EOF. One worker thread (`child::run_concurrent`) so `cancel`
//! is answered while a `watch` long-poll is blocked.

#![forbid(unsafe_code)]

use std::process::ExitCode;

use scode_git::service::GitService;
use scode_service::child;

fn main() -> ExitCode {
    if std::env::args_os().skip(1).any(|arg| arg == "--sandbox") {
        eprintln!(
            "scode-git: --sandbox is not supported: this panel service execs external CLIs and is intentionally unsandboxed (launch with Launch::new_unsandboxed)"
        );
        return ExitCode::from(2);
    }
    child::run_concurrent(GitService::new())
}
