# Audit v3 — BLOCKER: closing inherited fds before exec needs `unsafe` (M10, `crates/scode-service`)

| | |
|---|---|
| Status | resolved (Option 1 accepted, 2026-12-24) — the host keeps the everything-`CLOEXEC` invariant, pinned by a supervisor test; no helper crate, no `pre_exec`, `#![forbid(unsafe_code)]` untouched |
| Owner | fix-service subagent (pi `zai/glm-5.4`, terminal `fix-service`); follow-up `fix/svc-m10-m16-m17` (owner decision applied); orchestrator `t1fs` |
| Last updated | 2026-12-24 |
| Depends on | `/home/thragg/cache/audit-opus.md` M10; `research/notes/audit-v3-fix-service.md`; `research/notes/audit-v3-fix-svc-m10-m16-m17.md`; crate rule `#![forbid(unsafe_code)]` |

## What is done (safe)

`crates/scode-service/src/channel.rs` receives frames with `MSG_CMSG_CLOEXEC` (`RecvFlags::CMSG_CLOEXEC`;
rustix 1.1.6 does not set it itself — `backend/libc/net/syscalls.rs:191-217` passes the flags through
untouched). Every fd a service hands over with `SCM_RIGHTS` (the sealed memfd of a `shm` pixel reply, any
fd a compromised service injects) is therefore close-on-exec in the host and can no longer leak into
processes the host spawns later. Red → green: `tests/review_channel.rs::b9_received_fds_are_close_on_exec_and_do_not_leak_into_children`
(pre-fix: `the received memfd leaked through exec: 4 -> /memfd:review-0 (deleted)`; post-fix green).

## The owner decision (2026-12-24): Option 1

**Accepted:** the host keeps the invariant "every descriptor the host opens is close-on-exec". No helper
crate with `pre_exec` + `close_range(2)` (Option 2, rejected: it would add a crate with `unsafe` to the
workspace for a gap that is empty by construction).

### Evidence (follow-up `fix/svc-m10-m16-m17`, commit `6bc7d5b`)

`crates/scode-service/tests/fd_inheritance.rs` spawns the mock (`fd-list` mode: it reads `/proc/self/fd`
before opening anything else and answers `{ fds: { fd: target } }`) through the real `Supervisor`:

| test | what the host held while spawning | what the service saw | result |
|---|---|---|---|
| `m10_a_service_sees_only_its_document_the_socket_and_dev_null` | a second live service (its socket pair, wake pipe, reader thread), a `File`, a `UnixStream::pair`, a `pipe_with(CLOEXEC)`, a memfd, a bound `TcpListener`, an fd **received over `SCM_RIGHTS`**; one spawn per document kind (file opened `O_CLOEXEC`, memfd `MemfdOptions::new()`) | file doc: `0 → …/a.pdf, 1 → socket:[…], 2 → /dev/null`; memfd doc: `0 → /memfd:m10-doc (deleted), 1 → socket:[…], 2 → /dev/null` | green |
| `m10_a_file_document_too_shows_nothing_else` | — | `0 → …/a.pdf, 1 → socket:[…], 2 → /dev/null` | green |
| `m10_the_systemd_run_wrapper_of_a_memory_limit_passes_no_descriptor_either` | `memory_limit: Some(64 MiB)`: the service is exec'd by `systemd-run --user --scope` (`MemoryLimitStatus::Applied` on this box) | `0 → …/a.pdf, 1 → socket:[…], 2 → /dev/null` | green (skips cleanly without a user manager) |
| `m10_the_probe_sees_a_descriptor_the_host_keeps_without_cloexec` (the control) | one file opened **without** `O_CLOEXEC` (`rustix::fs::open(path, RDONLY, Mode::empty())`) | `0, 1, 2` **and `8 → …/leak.txt`** | green — the probe detects an inherited descriptor, and the only way one gets in is the host keeping it un-flagged |

Command (build slot 0): `cargo test -p scode-service --test fd_inheritance -- --nocapture`. The fd numbers
above are from that run (`~/cache/tmp/svc-f2-m10.log`, 2026-12-24). The test was not a bug reproduction:
on the pre-change code the invariant already held (0 extra fds), which is exactly the claim Option 1 makes;
the control test is the proof that the assertion is not void.

### Why `pre_exec` is not needed (and what would break the invariant)

`Command::stdin/stdout/stderr` only *replace* fds 0–2. Everything else the host holds **without**
`O_CLOEXEC` is inherited by every service. Today that set is empty for fds the host opens itself: std opens
files, sockets and pipes close-on-exec (the test's `File`, `UnixStream::pair`, `TcpListener`), this crate
uses `O_CLOEXEC`/`SOCK_CLOEXEC` for the document fd, the socket pair, the wake pipe (`supervisor.rs`,
`tests/common/mod.rs`), the memfd crate defaults to `MFD_CLOEXEC` (`MemfdOptions::new()`,
`memfd-0.6.6/src/memfd.rs:23-28`), and received fds are close-on-exec since the change above.

**The invariant is the host's to keep.** A future host (`scode-app`, the NSH bridge) breaks it by (a) opening
a document fd without `O_CLOEXEC` (e.g. `rustix::fs::open` without `OFlags::CLOEXEC`, `libc::memfd_create`
without `MFD_CLOEXEC`) or (b) inheriting an un-flagged fd from its own launcher (a terminal or IDE shell
that passes fd 3+). Both are visible to this test the moment they happen: add the host's fd kinds to the
"held" list of the first test and it fails with the leaked target. For (b), the launcher must set
`CLOEXEC` (every mainstream launcher does); nothing inside the repo can fix a foreign fd without `unsafe`.

## Options that were on the table (for the record)

| Approach | Why it was not taken |
|---|---|
| `std::os::unix::process::CommandExt::pre_exec` + `close_range(2)` / `closefrom(3)` | `pre_exec` is `unsafe fn` (runs after `fork` in a single-threaded context); the crate is `#![forbid(unsafe_code)]` and the rule for this pass is **not** to relax it. Option 2 (a `scode-service-sys` helper crate) was rejected by the owner on 2026-12-24. |
| `posix_spawn` file actions (`POSIX_SPAWN_CLOEXEC_DEFAULT`) | Rust's `Command` exposes no file actions; std picks `posix_spawn` only when nothing needs a fork hook |
| `LD_PRELOAD` / wrapper binary | another executable on the path, signing and trust problems; not a fix |
