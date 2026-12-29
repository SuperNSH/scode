# Post-audit fix pass — Batch A: sandbox, supervisor, pdf, img, archive (`core/audit-fix-a`)

| | |
|---|---|
| Status | done — items 1–8 of the Batch A brief fixed, red-first where a test could express it; all owned workspaces green |
| Owner | Batch A subagent (pi `zai/glm-5.4` thinking low, id `fix-a`); orchestrator `t1d7` |
| Last updated | 2026-12-23 |
| Depends on | `/home/thragg/cache/scode-audit-fix-brief.md` (Batch A only), `/home/thragg/cache/audit-security.md`, `/home/thragg/cache/audit-correctness.md`, `/home/thragg/cache/audit-verify.md`; base `master` `99d30d4` |
| Branch / worktree | `core/audit-fix-a` @ `/home/thragg/nsh/scode-wt-fix-a` (cut from `99d30d4`); one commit, no merge |

Verified = read/run on this box (x86_64, Linux 6.12.90+deb13-amd64, Landlock ABI 6); assumed = not run.
Files owned and touched: `crates/scode-service/`, `services/scode-pdf/{src/main.rs,tests/sandbox_required.rs}`,
`services/scode-img/{src/main.rs,src/header.rs,tests/lifecycle.rs}`, `services/scode-archive/{src/service.rs,tests/fault_suite.rs}`,
`THIRD_PARTY_NOTICES.md`. Nothing under `docs/`, `specs/`, `references/`, no UI files, no new dependency,
`#![forbid(unsafe_code)]` and `#![deny(missing_docs)]` untouched.

## Findings and fixes

| id | file:line (after) | fix | test | red → green |
|---|---|---|---|---|
| SEC H-1 | `crates/scode-service/src/sandbox/linux.rs:292-298` | `handle_access(AccessFs::from_all(abi))` (read **and** write family: `WriteFile`, `Remove*`, `Make*`, `Refer`, `Truncate`, `IoctlDev` per ABI); rules still grant `AccessFs::from_read(abi)` on `font_dirs` only; `SandboxReport.handled_access` exposes the bits | `tests/sandbox_linux.rs` `linux_sandbox_denies_…`: six new probes through the real sandboxed mock (`create`, `truncate`, `unlink`, `rename`, `mkdir`, `symlink` in a probe dir passed via `Launch::env`), all must be denied, the victim file must survive, `handled_access & WRITE_FAMILY_ABI1 == WRITE_FAMILY_ABI1`; probes live in `src/bin/mock.rs` `write_probes()` | red: `create was not denied under Landlock: {"create":{"ok":"()"},"mkdir":{"ok":"()"},"symlink":{"ok":"()"},"truncate":{"ok":"()"},"unlink":{"ok":"()"},…}` → green |
| SEC H-2 | `linux.rs:88`, `:91` | aarch64 `SOCKET = 198`, `ACCEPT = 202` | none possible on x86_64 | verified by header: `/usr/include/asm-generic/unistd.h` (package `linux-libc-dev 6.12.94-1`, read on this host): `__NR_socket 198` (l.522), `__NR_accept 202` (l.530). Every other aarch64 number in the table re-read from the same header (see §Syscall numbers) |
| SEC H-3 | `linux.rs:121` (`X32_BIT`), `:250`, `:265`, `:281-289` (`with_x32_twins`) | every denied syscall gets its x32 twin `nr \| 0x4000_0000` with the same rule chain (`with_x32_twins`), for the EPERM filter and the `clone3` ENOSYS filter; `seccompiler` 0.4.0 offers no predicate on `nr` itself (rules are `JEQ nr` chains, `backend/filter.rs:143-150`), so the twin entries are the safe-API form of the x32 denial | `tests/review_sandbox.rs` `d1`: `raw_x32_socket`, `raw_x32_execve`, `raw_x32_ptrace` asserted `errno 1` (previously recorded only) | red (first red run, before the x32 twins existed): `raw_x32_socket` was `errno 38` on this `X32_DISABLED` host and unasserted; green: `errno 1` — the filter answers before the kernel's x32 lookup |
| SEC M-6 | `linux.rs:71-83` (x86_64), `:105-117` (aarch64), `:216-231` | denied with `deny_fork`: `ptrace`, `process_vm_readv`, `process_vm_writev`, `kcmp`, `pidfd_open`, `pidfd_getfd`, `unshare`, `setns`, `mount`, `fsopen`, `open_tree`, `userfaultfd`, `bpf` | `d1`: `raw_unshare_userns`, `raw_kcmp`, `raw_process_vm_readv` → `errno 1`; `pidfd_open_self` → `permitted` | red: `pidfd_open must be denied: {"ok":"()"}` → green |
| SEC M-1 | `crates/scode-service/src/supervisor.rs:126-152` | `Launch::new` now `sandbox: true` (fail closed); explicit opt-out `Launch::new_unsandboxed(doc, args)` or `launch.sandbox = false`; field doc says who opts out (Batch B's unsandboxed panel services keep using `launch.sandbox = false`, their existing tests are unchanged) | existing sandbox tests unchanged (`launch.sandbox = true` redundant); `scode-service` tests that need the unsandboxed mock switched to `Launch::new_unsandboxed` (`tests/common/mod.rs`, `fault_suite.rs`, `review_supervisor.rs`) | by inspection: every `Launch::new` call site outside `scode-service` either sets `sandbox` explicitly or wants the sandbox (grep in the brief) |
| SEC M-1 | `services/scode-pdf/src/main.rs:19-30`, `services/scode-img/src/main.rs:30-41` | no `--sandbox` → exit 2 with `refusing to run unsandboxed` before byte 0; `--no-sandbox` (`child::NO_SANDBOX_FLAG`) is the explicit test-only opt-out, never passed by the supervisor (`crates/scode-service/src/child.rs:615` `NO_SANDBOX_FLAG`, `:621-633` `sandbox_choice`) | pdf `tests/sandbox_required.rs` ×4; img `tests/lifecycle.rs` `without_a_sandbox_flag_or_with_a_malformed_policy_the_binary_exits_2` | red pdf: `left: None, right: Some(2)` (the binary ran on; see "found on the way"); red img: `left: Some(1)` ("read: E_IO: Socket operation on non-socket" — it had passed the gate and tried to serve) → green |
| SEC M-2 | `services/scode-pdf/src/main.rs:41-54`, `services/scode-img/src/main.rs:60-74` | malformed `--sandbox` JSON → `E_PARSE "sandbox policy json: …"` → exit 2; `unwrap_or_default()` gone. `--sandbox` without a JSON stays the empty-rules policy (documented form) | pdf `malformed_policy_json_exits_2_instead_of_defaulting`, img gate test (second case) | red pdf: exit `None`/not 2 (it silently ran with the default policy incl. `~/.fonts`) → green |
| SEC M-3 | `channel.rs:134-141` `shutdown_read`; `supervisor.rs:921` (close, after `shutdown?`), `:925` (after `reap`), `:807` (`Drop`), `:880` (`fault`), `:1067-1070` (reader treats the cut frame as ours when `closing`) | `close()` shuts the read side down, so a reader blocked inside `Channel::recv()` wakes at once (EOF / `eof inside frame`), `finish()` runs, the key leaves `state.services` | `tests/fault_suite.rs` `f11_close_unblocks_a_reader_stuck_mid_frame_behind_a_detached_grandchild` (new mock mode `wedge`: half a prefix, then a `/bin/sleep 60` in its own process group holding fd 1) | red: `close must not depend on the grandchild releasing fd 1: ScodeError { code: Io, message: "service 1476867 did not exit within 5.25s" }` → green: close in < 2 s, zero threads, `Closed`, key reusable |
| SEC L-8 | `supervisor.rs:332-347` (`kill_group`), `:348-374` (`try_wait`) | `kill_group` runs only while the child is alive or a zombie (`exited` + `reaped` flags); `try_wait` first asks `waitid(P_PID, WEXITED\|WNOHANG\|WNOWAIT)` and kills the group **while the zombie still pins the pid**, then reaps — so `f6` (same-group grandchild killed on close) keeps holding and no `killpg` can follow a reap | existing `f6_spawn_child_group_is_killed_on_close` (it failed with a naive `!reaped` guard: `sleep 60 survived killpg`), green with the zombie-pinned kill | red (intermediate state, quoted above) → green |
| CORR MED bystander | `supervisor.rs:415-417` | `Fault::Deadline` → `E_TIMEOUT "service faulted"` + `deadline N ms` for the non-specific waiters | `f12_bystander_waiters_of_a_deadline_fault_answer_timeout` | red: `ScodeError { code: Cancelled, message: "service faulted", detail: Some("deadline 300 ms") } left: Cancelled right: Timeout` → green |
| CORR MED race | `supervisor.rs:698-706` | after inserting the waiter, re-check `generation`; on mismatch remove it and answer `E_CANCELLED "superseded by generation bump"` without sending | `f14_requests_racing_bump_gen_are_never_stranded` (3 requester threads × 200 requests against a 200 µs bumper; every answer `Ok` or `Cancelled`, state `Active`, no quarantine) | not deterministically red (the window is a few hundred ns); passes before and after — regression guard |
| CORR MED cancel | `supervisor.rs:238-252` | `bump_gen` writes `Request{id: fresh, gen: next, op: cancel, params: {gen: next-1}}` best-effort (`let _ = send_frame`), never waits, after releasing the waiters | `f13_bump_gen_sends_cancel_to_the_service_and_keeps_it_healthy` (synchronous mock logs `cancel 0`, then a fresh request at gen 1 answers `Ok`, `Active`, no quarantine) | red: `the service never received a cancel for generation 0: Ok("1\n")` → green |
| SEC L-4 | `services/scode-archive/src/service.rs:67-73` | truncate on a char boundary (walk back while `!is_char_boundary`) | `tests/fault_suite.rs` `f_multibyte_comment_cut_on_a_char_boundary_opens` (comment = 30 719 × `a` + `é` + 1 KiB) | red: `E_INTERNAL "dispatch panicked", detail "end byte index 30720 is not a char boundary; it is inside 'é'"` → green: `commentTruncated true`, 30 719 bytes, ends with `a` |
| SEC L-5 | `services/scode-img/src/header.rs:312`, `:334` | `rest.get(8 + len + 4..)?` / `rest.get(8 + len + (len & 1)..)?` — a chunk that ends at the head edge yields `None` (no orientation) like every other truncated chunk instead of panicking | `header::tests::chunk_ending_at_the_head_edge_is_not_an_orientation` (PNG and WebP) | red: `panicked at src/header.rs:312:21: range start index 17 out of range for slice of length 13` → green |
| VERIFY MED (a) | `THIRD_PARTY_NOTICES.md:6-9`, `:22-25`, `:55` | policy sentence extended (data assets get rows, licences as read); rows for the 14 Foxit/PDFium base-14 PFB fonts (BSD-3-Clause, `LICENSE_FOXIT` read), the three ICC profiles (CC0-1.0, `assets/LICENSE.txt` read), `vello_shaders/shader/UNLICENSE` (The Unlicense, read); `hayro-ccitt` 0.5.0 / `hayro-postscript` 0.2.0 row (registry `Cargo.toml` `license` read); `wasmtime` row spells out `Apache-2.0 WITH LLVM-exception` | — | rows 40 → 44 (`awk '/^\| / && !/^\| Component/' THIRD_PARTY_NOTICES.md \| wc -l`) |

### Coupling with Batch B (as instructed)

* `Launch::new` is sandboxed by default. Opt-out: `Launch::new_unsandboxed(doc, args)` or `launch.sandbox = false`
  (documented on the field). `services/scode-git/tests/common/mod.rs:142` already uses `launch.sandbox = false`;
  `scode-acp`/`scode-ext-host` tests set `sandbox` explicitly. No Batch B file was touched.
* The `cancel {gen}` notification is **ungated** (no `SupervisorConfig` option). Why it is safe for every loop:
  * `child::run` (synchronous, `child.rs:453`): the frame is queued behind the running request; the dispatch answers
    it (`Op::Cancel` → its normal reply, or `E_UNSUPPORTED` as in `scode-pdf/src/service.rs:125`); the host reader
    finds no waiter for that fresh id and drops the reply. No fault path: a protocol fault needs a bad frame, and
    the service's own reply is well-formed.
  * `child::run_concurrent` (`child.rs:211`): `cancel` is answered on the main loop before the worker, exactly the
    manual `Op::Cancel` request the ext-host and git tests already send.
  * The write is `let _ = send_frame(..)`: a closed socket or a busy peer never faults the service.
  `f13` proves the synchronous case end to end (mock logs `cancel 0`, service stays `Active`).
* Found on the way: `child::run_concurrent` on a non-socket fd 1 (a pipe) **hangs in `poll` forever** instead of
  exiting — the first pdf red run sat 49 min on it. `stdout_channel` (`child.rs:541-557`) now fails fast with
  `ENOTSOCK` ("Socket operation on non-socket"), the message the existing img test asserts. pdf and ext-host (both
  `run_concurrent`) gain a fail-fast exit 1 there.

## Syscall numbers (verified by header, not by kernel source — `references/` has no kernel tree)

| arch | source read | constants |
|---|---|---|
| aarch64 | `/usr/include/asm-generic/unistd.h` (`linux-libc-dev 6.12.94-1`, this host) | socket 198, socketpair 199, bind 200, listen 201, accept 202, connect 203, accept4 242, clone 220, execve 221, execveat 281, clone3 435, setsid 157, io_uring 425-427, ptrace 117, unshare 97, setns 268, process_vm_readv 270, process_vm_writev 271, kcmp 272, bpf 280, userfaultfd 282, open_tree 428, fsopen 430, pidfd_open 434, pidfd_getfd 438, mount 40 |
| x86_64 | Android NDK 27.0 copy of the kernel UAPI header `…/sysroot/usr/include/x86_64-linux-android/asm/unistd_64.h` (no `asm/unistd_64.h` on this Debian box) | socket 41, socketpair 53, connect 42, accept 43, accept4 288, bind 49, listen 50, execve 59, execveat 322, fork 57, vfork 58, clone 56, clone3 435, setsid 112, io_uring 425-427, ptrace 101, process_vm_readv 310, process_vm_writev 311, kcmp 312, bpf 321, userfaultfd 323, mount 165, setns 308, unshare 272, open_tree 428, fsopen 430, pidfd_open 434, pidfd_getfd 438 |

The x86_64 numbers are **verified-by-reference** (a vendor copy of `arch/x86/entry/syscalls/syscall_64.tbl`,
not the kernel source); aarch64 is verified against the installed UAPI header.

## Commands (every cargo invocation behind `bash ~/cache/scode-build-guard.sh`)

```sh
export PATH=/home/thragg/.cargo/bin:$PATH TMPDIR=$HOME/cache/tmp CARGO_BUILD_JOBS=2 \
       CARGO_PROFILE_DEV_DEBUG=0 RUSTC_WRAPPER=/usr/bin/env MALLOC_ARENA_MAX=1
# red (src stashed / reverted, tests in place)
CARGO_TARGET_DIR=$HOME/cache/fixa-target cargo test -p scode-service --no-fail-fast --test fault_suite \
  --test sandbox_linux --test review_sandbox -- --test-threads=1 f11_close f12_bystander f13_bump \
  f14_requests linux_sandbox_denies d1_sandbox_probes d4_f09          # fixa-red-service.log, fixa-red-service-2.log
CARGO_TARGET_DIR=$HOME/cache/fixa-scode-archive-target cargo test --manifest-path services/scode-archive/Cargo.toml --test fault_suite f_multibyte
CARGO_TARGET_DIR=$HOME/cache/fixa-scode-img-target cargo test --manifest-path services/scode-img/Cargo.toml -p scode-img --lib chunk_ending
CARGO_TARGET_DIR=$HOME/cache/fixa-scode-img-target cargo test --manifest-path services/scode-img/Cargo.toml -p scode-img --test lifecycle without_a_sandbox_flag
CARGO_TARGET_DIR=$HOME/cache/fixa-scode-pdf-target cargo test --manifest-path services/scode-pdf/Cargo.toml -p scode-pdf --test sandbox_required
# green
CARGO_TARGET_DIR=$HOME/cache/fixa-target cargo test --workspace --no-fail-fast
CARGO_TARGET_DIR=$HOME/cache/fixa-target cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --all -- --check
for svc in scode-archive scode-pdf scode-img: CARGO_TARGET_DIR=$HOME/cache/fixa-$svc-target cargo test --manifest-path services/$svc/Cargo.toml --workspace --no-fail-fast
  clippy: --workspace [--no-deps --exclude reader-core --exclude reader-export for pdf] --all-targets -- -D warnings
  fmt: archive `cargo fmt --all -- --check`; img `cargo fmt -p scode-img -- --check`; pdf `rustfmt --edition 2024 --check src/lib.rs src/main.rs tests/*.rs benches/*.rs`
```

Logs: `~/cache/fixa-red-{service,service-2,archive,img,img-lib,pdf}.log`, `~/cache/fixa-green-{root,img,archive,pdf}*.log`.

## Counts (per workspace, after the fix)

| workspace | tests | clippy | fmt | Δ vs §15.4 |
|---|---|---|---|---|
| root (`cargo test --workspace --no-fail-fast`) | **1398 passed / 0 failed / 12 ignored** (scode-service alone retested after the last clippy-only edit: 77 / 0 / 1) | 0 | 0 | +4 (`f11`–`f14`) |
| `services/scode-pdf` | **125 / 0 / 1** | 0 (`--no-deps --exclude reader-core --exclude reader-export`) | 0 (our files) | +4 (`sandbox_required.rs`) |
| `services/scode-img` | **33 / 0 / 1** | 0 | 0 (`-p scode-img`) | +2 (gate test, header unit test) |
| `services/scode-archive` | **32 / 0 / 1** | 0 | 0 | +1 (comment test) |

`scode-ext --features wasm`, `scode-git`, `scode-acp`, `scode-ext-host` depend on `scode-service` but were not
built here (not owned; the orchestrator's closing gate covers them). Behaviour they will see: `Launch::new`
passes `--sandbox` unless they opt out (git's test already does); `bump_gen` writes one `cancel` frame; a
non-socket fd 1 makes `run_concurrent` exit 1 instead of hanging.

## Residuals

* **x32**: only the twins of denied syscalls are refused (safe-API limit); every other x32 syscall stays allowed
  exactly like its native twin. A deny-all-x32 rule needs a raw `nr` comparison (`seccompiler` cannot express it).
* **aarch64**: `SOCKET`/`ACCEPT`/mount-family numbers verified by header only; no aarch64 box ran the probes.
* **`sendto`/`sendmsg`/`recvfrom`** are still not denied (audit H-2 note): `socket` is denied on both arches now,
  and the only socket a sandboxed service holds is its own fd 1.
* **`{}` is a malformed policy** for pdf/img (every `SandboxPolicy` field is required): the img EOF test now passes a
  complete policy. The supervisor always serialises its full `SandboxPolicy`, so no production path sends `{}`.
* **Font-dir grants** (`L-10`) unchanged: the supervisor's default policy still lists `/usr/share/fonts`,
  `~/.fonts`, `~/.local/share/fonts` and pdf never reads them; rules follow symlinks at apply time.
* **`close()` bound as `E_IO "did not exit within"`** (correctness LOW) unchanged — not in the Batch A list.
* `review_channel.rs` `b3_zero_length_fd_message_is_harmless…` counts process-wide fds and can fail when the test
  binary runs its tests on parallel threads (`fd leak: baseline 22, now 4` in the first full run); it passes with
  `--test-threads=1` and in the final full root run. Pre-existing; not touched.
* Mock mode `wedge` leaves its `/bin/sleep 60` behind only if `f11` aborts before the `kill`; the test kills it
  on every path that reaches the assertion.
* The closing gate (all workspaces, 25× `vim_properties`, TLC) is the orchestrator's; this note covers the four
  workspaces above.
