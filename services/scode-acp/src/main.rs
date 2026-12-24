//! `scode-acp`: the C3 agents panel service binary.
//!
//! Contract (`docs/ARCHITECTURE-EXTENSIONS.md` §6.3): fd 1 is the `scode-ipc/v1` socket.
//! Unlike the viewer services this one is **not self-sandboxed** (recorded decision): it
//! execs a user-chosen agent CLI that needs the network, the home dir and the workspace, and
//! seccomp/Landlock filters survive `exec`. It exits 0 on socket EOF after killing the
//! agent's process group (`SIGKILL`, no grace, so the exit stays under 250 ms). Exits 2 on
//! `--sandbox` (launch with `Launch::new_unsandboxed`). The loop is `child::run_concurrent`:
//! every op answers at once, so `events` and `cancel` are read while a turn runs.

#![forbid(unsafe_code)]

use std::process::ExitCode;

use scode_acp::service::AcpService;
use scode_service::child;

fn main() -> ExitCode {
    if std::env::args_os().skip(1).any(|arg| arg == "--sandbox") {
        eprintln!(
            "scode-acp: --sandbox is not supported: this panel service execs external CLIs and is intentionally unsandboxed (launch with Launch::new_unsandboxed)"
        );
        return ExitCode::from(2);
    }
    let service = AcpService::new();
    let code = child::run_concurrent(service.clone());
    service.shutdown();
    code
}
