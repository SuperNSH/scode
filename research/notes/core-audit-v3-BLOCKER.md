# Audit v3 — BLOCKER: closing inherited fds before exec needs `unsafe` (M10, `crates/scode-service`)

| | |
|---|---|
| Status | open (constraint recorded; safe part done) |
| Owner | fix-service subagent (pi `zai/glm-5.4`, terminal `fix-service`); orchestrator `t1fs` |
| Last updated | 2026-12-24 |
| Depends on | `/home/thragg/cache/audit-opus.md` M10; `research/notes/audit-v3-fix-service.md`; crate rule `#![forbid(unsafe_code)]` |

## What is done (safe)

`crates/scode-service/src/channel.rs` receives frames with `MSG_CMSG_CLOEXEC` (`RecvFlags::CMSG_CLOEXEC`;
rustix 1.1.6 does not set it itself — `backend/libc/net/syscalls.rs:191-217` passes the flags through
untouched). Every fd a service hands over with `SCM_RIGHTS` (the sealed memfd of a `shm` pixel reply, any
fd a compromised service injects) is therefore close-on-exec in the host and can no longer leak into
processes the host spawns later. Red → green: `tests/review_channel.rs::b9_received_fds_are_close_on_exec_and_do_not_leak_into_children`
(pre-fix: `the received memfd leaked through exec: 4 -> /memfd:review-0 (deleted)`; post-fix green).

## What is not done (needs `unsafe`)

M10's second half — *closing every other inherited descriptor in the child before `exec`* — cannot be
written with the safe APIs this crate allows:

| Approach | Why it is out of reach here |
|---|---|
| `std::os::unix::process::CommandExt::pre_exec` + `close_range(2)` / `closefrom(3)` | `pre_exec` is `unsafe fn` (the closure runs after `fork` in a single-threaded context); the crate is `#![forbid(unsafe_code)]` and the rule for this pass is **not** to relax it |
| `posix_spawn` file actions (`POSIX_SPAWN_CLOEXEC_DEFAULT`) | Rust's `Command` exposes no file actions; std picks `posix_spawn` only when nothing needs a fork hook |
| `LD_PRELOAD` / wrapper binary | another executable on the path, signing and trust problems; not a fix |

`Command::stdin/stdout/stderr` only *replace* fds 0–2. Everything else the host holds **without**
`O_CLOEXEC` is inherited by every service. Today that set is, by construction, empty for fds the host
opens itself: std opens files, sockets and pipes close-on-exec; this crate uses `O_CLOEXEC`/`SOCK_CLOEXEC`
for the document fd, the socket pair, the wake pipe (`supervisor.rs`, `tests/common/mod.rs`), and received
fds are close-on-exec since the change above. What remains is anything the **host process inherited from
its own parent** without `CLOEXEC` (a terminal or launcher that passes fds, an fd 3+ left open by an
IDE shell) — nothing in this repo does that on this box (verified by reading every `open`/`socket`/`pipe`
call site in `crates/scode-service`; assumed for `crates/scode-app`, which does not use the supervisor yet).

## Options for the owner (decision needed)

1. **Accept the constraint** (recommended for M1): the host keeps the invariant "every fd is
   close-on-exec" (cheap to verify: a test that spawns `ls /proc/self/fd` through the supervisor and
   asserts only 0, 1, 2 are visible). Nothing to relax.
2. **A helper crate** (`scode-service-sys`, `#![deny(unsafe_code)]` *off*, ~20 lines) that adds a
   `pre_exec` closure calling `close_range(3, u32::MAX, 0)` on Linux ≥ 5.9, `closefrom` elsewhere.
   `scode-service` would depend on it behind a feature; the `forbid` stays in this crate. Needs an
   owner decision because it adds a crate with `unsafe` to the workspace.

Until one is chosen, the gap is limited to fds the *host* inherits un-flagged from outside the repo;
the sandbox does not see them either way (Landlock does not restrict already-open fds, but a leaked
fd is still a capability the service could `read`/`write`).
