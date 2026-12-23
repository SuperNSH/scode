//! `scode-git`: the C3 git panel service binary.
//!
//! Contract (`docs/ARCHITECTURE-EXTENSIONS.md` §2 C3, §6.2): fd 1 is the `scode-ipc/v1`
//! socket; the document fd 0 is the repository root directory (the supervisor's quarantine
//! key), the path arrives in `open { root }`. No self-sandbox: the service execs `git`
//! (`why:` in [`scode_git::git`]); containment is the supervisor's process group, deadline and
//! quarantine. Exits 0 on socket EOF. One worker thread (`child::run_concurrent`) so `cancel`
//! is answered while a `watch` long-poll is blocked.

#![forbid(unsafe_code)]

use std::process::ExitCode;

use scode_git::service::GitService;
use scode_service::child;

fn main() -> ExitCode {
    child::run_concurrent(GitService::new())
}
