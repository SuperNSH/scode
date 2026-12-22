# core-service — `crates/scode-service` (WS2, `scode-ipc/v1`, `ProcessSupervisor`, `ServiceLocator`, `PlatformSandbox`)

| | |
|---|---|
| Status | done (one residual: cgroup `memory.max` unsupported on this box, measured) |
| Owner | subagent `service` (pi `zai/glm-5.4`, terminal `t1d7` orchestrator) |
| Last updated | 2026-12-22 |
| Depends on | `docs/ARCHITECTURE-EXTENSIONS.md` §5.2, §6, §9; ADR-0006; PRD 110/120; `specs/tla/README.md`; `/home/thragg/cache/scode-brief-service.md` |
| Branch / worktree | `core/service` @ `/home/thragg/nsh/scode-wt-service` (cut from `master` `84ea18e`) |

Verified = read/run on this box; assumed = not measured. Numbers come from the commands below
(`CARGO_TARGET_DIR=$HOME/cache/service-target`, `CARGO_BUILD_JOBS=2`, `CARGO_PROFILE_DEV_DEBUG=0`,
`TMPDIR=$HOME/cache/tmp`, `bash ~/cache/scode-build-guard.sh` before every cargo invocation).

## What landed (exact paths)

| Path | Content |
|---|---|
| `Cargo.toml`, `Cargo.lock` | `crates/scode-service` added to `members` and `[workspace.dependencies]`; new locked deps |
| `crates/scode-service/Cargo.toml` | features `default = ["host", "sandbox", "mock"]`; `[[bin]] scode-mock-service` (`required-features = ["mock","host"]`); `[[bench]] ipc_bench` |
| `crates/scode-service/src/lib.rs` | `#![forbid(unsafe_code)] #![deny(missing_docs)]`; no tokio (std threads + `parking_lot`) |
| `crates/scode-service/src/ipc.rs`, `src/frame.rs`, `src/wire.rs`, `src/channel.rs` | `scode-ipc/v1`: `FrameCodec`, `Frame`, `Limits` (64 KiB header cap, 256 MiB payload cap), typed `FrameError::Eof`, `Request`/`Op`/`Reply`/`WireError`/`PixelSource`, pixel-length contract on write **and** read, `Channel` with `SCM_RIGHTS` fd passing (`rustix::net::sendmsg`/`recvmsg`, safe) |
| `crates/scode-service/src/child.rs` | service-side loop every C3 binary runs: `child::run`/`run_on` (fd 0 = document, fd 1 = socket), `Dispatch`, `Answer`, `sealed_memfd` (write/shrink/grow/seal seals via `memfd`), `shm_answer`, `stdout_channel`, `document`, `sandbox_arg` |
| `crates/scode-service/src/supervisor.rs` | `Supervisor`, `SupervisorConfig`, `Launch`, `ServiceHandle`, `ServiceState`, `ServiceKey` (`ServiceId` + `DocIdentity{dev,ino}`), `SupervisorStats`, `MemoryLimitStatus`, `release_quarantine`, `hide`/`show`/`close` |
| `crates/scode-service/src/locator.rs` | `ServiceLocator`, `ServiceId`, `ResolvedService`, `BundleVerifier`, `NoVerifier`, `Ed25519Verifier` (stub → `E_UNSUPPORTED`) |
| `crates/scode-service/src/sandbox.rs`, `src/sandbox/linux.rs` | `PlatformSandbox`, `SandboxPolicy`, `NoSandbox`; `LinuxSandbox` (seccompiler → Landlock ABI 6→1 → caps) |
| `crates/scode-service/src/cgroup.rs` | `CgroupV2::try_new` / `apply` / `remove`, best-effort `E_UNSUPPORTED` |
| `crates/scode-service/src/bin/mock.rs` | `scode-mock-service` modes: `echo hang lie-payload flood-header crash ignore-eof spawn-child slow panic-on-op sandbox-selftest cgroup-selftest shm-pixels fd0`, flags `--sandbox [json] --slow-ms N --panic-op OP`; request-id log at `$SCODE_MOCK_LOG` |
| `crates/scode-service/tests/{fault_suite.rs,child_loop.rs,ipc_props.rs,sandbox_linux.rs,common/mod.rs}` | fault suite, child loop, proptest, sandbox self-test |
| `crates/scode-service/benches/ipc_bench.rs` | divan `frame_roundtrip_4k_json`, `frame_roundtrip_1224x1584_rgba` |
| `specs/tla/ServiceLifecycle.tla`, `ServiceLifecycle.cfg`, `nightly/ServiceLifecycle.two-docs.cfg`, `nightly/README.md`, `README.md` (one spec row + traceability rows only) | TLA+ spec (see §TLA+) |
| `THIRD_PARTY_NOTICES.md` | 3 "idea" rows (VeloFiles no-replay, darkline sticky quarantine, OwlCommander `catch_unwind` reply); no code copied |

### Design facts worth knowing

- **Frame** (`frame.rs`): `u32 LE header_len (1..=65536) | u32 LE payload_len (0..=max_payload) | JSON | bytes`.
  Both lengths are checked before any body byte is read or allocated (`tests/ipc_props.rs::oversized_lengths_rejected_before_body`
  proves with a byte-counting reader: exactly 8 bytes read for `header_len = 65537` and `u32::MAX`). EOF at a frame boundary is
  `FrameError::Eof` (→ `ScodeError{code: E_IO, message: "eof"}`); EOF inside a frame, non-UTF-8, bad JSON, oversize and
  pixel-length lies are `E_PARSE` (`"pixel length mismatch"` for the pixel case).
- **Pixel contract** (`wire.rs::check_pixel_contract`, called by the codec on write and read): for `pixels.inline`,
  `w > 0 && h > 0 && (w as u64)*(h as u64)*4 == payload_len` with checked u64 math; for `pixels.shm`, `payload_len == 0`.
  Alpha contract: straight (non-premultiplied) RGBA8 rendered onto an opaque background, row-major.
- **fd passing**: safe path exists — `rustix::net::{sendmsg, recvmsg}` with `SendAncillaryMessage::ScmRights` /
  `RecvAncillaryMessage::ScmRights`; the child seals a `memfd` (`memfd` 0.6.6: `SealWrite|SealShrink|SealGrow|SealSeal`).
  No `BLOCKER` note was needed; `#![forbid(unsafe_code)]` is intact.
- **Supervisor** (`supervisor.rs`): `spawn` = `Command::new(bin).args(..).env_clear().envs(..).stdin(doc).stdout(socket).process_group(0)`;
  the child gets an fd, never a path. Reader thread per service matches replies by `id`; `reply.gen < gen` → dropped
  (`stats.stale_dropped`). `request(.., timeout)` waits on a `parking_lot::Condvar`; expiry → `killpg(pgid, SIGKILL)` → the
  waiter gets `E_CANCELLED` with `detail "deadline:<ms>"` and the key is quarantined. `fault()` is idempotent (first reason
  wins) and settles every waiter exactly once — **never replay**. Quarantine is sticky: `spawn` refuses the key with
  `E_PERMISSION` until `release_quarantine`. `close()` = `shutdown(Write)` (child reads EOF) → `kill_grace` (250 ms) → `killpg`
  → reader `wait()` → `reaped`; after reaping the group is swept once more so descendants (e.g. a forked `sleep`) die.
  `hide()` arms the single-shot 30 s timer on the one timer thread; `show()` cancels it; expiry = `close()`. The timer thread
  exists only while a service is registered or a kill is pending (`Condvar::wait_for` to the earliest deadline, no polling) and
  exits when the last service is reaped. No `PDEATHSIG` (`why:` it fires on the creating thread's exit, not the process).
  `Drop for Supervisor` kills every live group (waiters get `E_CANCELLED "supervisor dropped"`).
- **Sandbox order** (`sandbox/linux.rs`): (1) seccomp-bpf via `seccompiler` 0.4.0 (`apply_filter_all_threads`, it sets
  `PR_SET_NO_NEW_PRIVS`): allow-list of denies with default Allow; two stacked filters — EPERM for `socket socketpair connect
  accept accept4 bind listen execve execveat fork vfork clone(without CLONE_THREAD)`, ENOSYS for `clone3` (glibc falls back to
  `clone`); (2) Landlock via `landlock` 0.4.8: probe ABI 6→1 with `CompatLevel::HardRequirement` (no silent downgrade), read-only
  rules for `font_dirs` only, `restrict_self()` must report `FullyEnforced` + `no_new_privs`; (3) `caps` 0.5.6: effective/
  permitted/inheritable are read and cleared **only if non-empty** — on this box the service holds none (`had_capabilities:
  false`, measured), and under `NO_NEW_PRIVS` with `execve` denied nothing can be regained, so the step is a verified no-op.
  Never `RLIMIT_AS`, never `PR_SET_PDEATHSIG`. `apply` fails closed with `E_PERMISSION`.
- **cgroup** (`cgroup.rs`): own cgroup under the caller's unified-hierarchy path; every failure is `E_UNSUPPORTED` with the
  syscall outcome in `detail`; the supervisor then records `MemoryLimitStatus::MemtagOnly(..)` and runs `memtag`-only.
- **Locator**: `services_dir/<id>` first, then `data_dir/services/<id>/<ver>` through `BundleVerifier::verify`
  (`Ed25519Verifier` is a stub returning `E_UNSUPPORTED`: no key on this box). Nothing executes at construction.

### Dependencies (license verified by reading the crate's LICENSE files in the registry cache)

| Crate | Pin | License (files read) | Used for |
|---|---|---|---|
| `rustix` | `=1.1.6` (features `net process fs std`) | Apache-2.0 OR MIT OR ISC (`LICENSE-APACHE`, `LICENSE-MIT`) | `fstat`, `open` helpers in tests, `kill_process_group`, `sendmsg`/`recvmsg` with `ScmRights` |
| `memfd` | `=0.6.6` | Apache-2.0 OR MIT (`LICENSE-APACHE`, `LICENSE-MIT`) | sealed memfd creation + seals |
| `landlock` | `=0.4.8` | MIT OR Apache-2.0 (`LICENSE-MIT`, `LICENSE-APACHE`) | Landlock ruleset (ABI probing, `restrict_self`) |
| `seccompiler` | `=0.4.0` | Apache-2.0 OR BSD-3-Clause (`LICENSE-APACHE`, `LICENSE-BSD-3-Clause`); Apache-2.0 chosen | seccomp-bpf filters |
| `caps` | `=0.5.6` | MIT/Apache-2.0 (`LICENSE-MIT`, `LICENSE-APACHE-2.0`) | capability read/clear |
| `serde`, `serde_json`, `thiserror`, `parking_lot`, `scode-proto`; dev `proptest`, `divan`, `tempfile` | workspace pins | as in root `Cargo.toml` | — |

`sendfd`/`socket2`+`nix` were not needed: `rustix` already exposes safe SCM_RIGHTS. The non-default build
`--no-default-features --features sandbox` (the shape later services depend on) and `--no-default-features` (ipc only) both
`cargo check` clean; `memfd` and `parking_lot` are optional under `host`.

## Commands and counts

| Command | Result |
|---|---|
| `cargo test -p scode-service --no-fail-fast` | **38 passed / 0 failed / 1 ignored** — lib 12, `child_loop` 3, `fault_suite` 14 (+1 ignored), `ipc_props` 8, `sandbox_linux` 1 |
| `cargo test -p scode-service --test fault_suite f8b -- --ignored` | 1 passed / 0 failed (60.2 s) |
| `cargo clippy -p scode-service --all-targets -- -D warnings` | clean |
| `cargo fmt --all -- --check` | clean |
| `cargo check --workspace` | ok (root resolves; one pre-existing-style warning `unused workspace dependency scode-service` — the brief mandates the `[workspace.dependencies]` entry) |
| `cargo check -p scode-service --no-default-features --features sandbox` / `--no-default-features` | ok |
| `cargo bench -p scode-service` | see §Bench |
| `cd specs/tla && TLA2TOOLS_JAR=/home/thragg/nsh/scode/specs/tla/tla2tools.jar ./run.sh` | all 6 specs green (see §TLA+) |

## Measured

### Fault suite (each spawns the real `scode-mock-service` through `Supervisor`)

| Test | Observed |
|---|---|
| `f1` hang, 300 ms deadline | `E_CANCELLED` + `detail "deadline:300"` returned between 300 and 550 ms; `Quarantined{reason: "deadline 300 ms"}`; `/proc/<pid>` gone; `threads_alive == 0`, `reaper_alive == false` |
| `f2` lie-payload (`w*h*4 != payload_len`) | `E_PARSE "pixel length mismatch"`; quarantined |
| `f3` flood-header (`header_len = 0xFFFFFFFF`, then `65537`) | `E_PARSE` "header_len … exceeds 65536" before any body read; quarantined |
| `f4` crash (exit 7) with 2 waiters | each waiter exactly one `E_CANCELLED` (detail "exit code 7"); key refused with `E_PERMISSION` until `release_quarantine`; request log has exactly one line per id (`["1"]`) — nothing re-sent; after release the same document spawns again |
| `f5` ignore-eof | `close()` returns after the 250 ms grace + kill; `/proc/<pid>` gone (no zombie) |
| `f6` spawn-child (`/bin/sleep 60` in the pgid) | `pgrep -f "sleep 60"` empty after `close()` |
| `f7` gen bump during a 400 ms reply | old waiter `E_CANCELLED` "generation:1"; new-gen waiter answered; `stale_dropped == 1` |
| `f8` zero idle | 2 services → `threads_alive == 3` (2 readers + timer); after both closes `threads_alive == 0`, `reaper_alive == false`, `active == 0`, `pgrep -f scode-mock-service` empty; second spawn for a live key → `E_CONFLICT` |
| `f8b` (`-- --ignored`, 60 s) | supervisor threads present during the window: 0; voluntary context switches of non-harness threads: 0 (the libtest main thread made 1, excluded) |
| `f9` panic-on-op | `E_INTERNAL` reply with detail "mock panic on status" and the same request id; service stays `Active` and answers the next request |
| hidden timer | `hide()` → `Hidden`; `show()` cancels; second `hide()` → stopped and reaped within the 200 ms test delay |
| shm-pixels | `PixelSource::Shm{slot:1,len:128}`, 1 fd, all four seals present, 128 zero bytes |
| dropping the supervisor with a live `ignore-eof` service | pid gone within 2 s |

Whole `fault_suite` run: 2.05 s.

### Sandbox self-test (`scode-mock-service sandbox-selftest --sandbox`, spawned by the supervisor)

```json
{"applied": true, "report": {"landlock_abi": 6, "font_rules": 2, "had_capabilities": false},
 "read_etc_hostname": {"err": "Permission denied (os error 13)"},
 "udp_bind": {"err": "Operation not permitted"}, "tcp_connect": {"err": "Operation not permitted"},
 "exec_true": {"err": "Operation not permitted"}, "thread_ran": true,
 "fd0_bytes": {"ok": "23"}, "memfd_size": {"ok": "3"}}
```

`font_rules: 2` = two of the four default font dirs exist on this box (missing dirs are skipped by `path_beneath_rules`;
the ruleset is still fully enforced). Threads, the inherited fd 0 and `memfd_create` keep working.

### cgroup v2 `memory.max` on this box (measured from a spawned child)

`cgroup-selftest` in the child: `{"created": false, "code": "E_UNSUPPORTED", "detail": "write +memory to
cgroup.subtree_control: Device or resource busy (os error 16)"}` — the caller's cgroup
(`…/app.slice/hc-hold-*.service`) has member processes, so enabling `memory` in its `subtree_control` fails with `EBUSY`
("no internal process" constraint). The supervisor with `memory_limit: Some(..)` reports `MemoryLimitStatus::MemtagOnly(..)`
with that detail and runs `memtag`-only (`fault_suite::f10`). This differs from the orchestrator's shell probe (`EPERM` on
`memory.max`, subtree_control empty) because the child fails one step earlier.

### Bench (`cargo bench -p scode-service`, divan 0.1.21, release `lto = "thin"`, 100 samples)

| Bench | Median | Throughput (write + read, one frame) |
|---|---|---|
| `frame_roundtrip_4k_json` (4096 B frame) | 1.221 µs | 3192 MiB/s |
| `frame_roundtrip_1224x1584_rgba` (1224·1584·4 = 7,750,464 B = 7.39 MiB payload) | 10.23 ms | 723 MiB/s |

The read side allocates and zero-fills the 7.4 MiB payload (`vec![0; len]`) before `read_exact`; that is the dominant cost.
Assumed: a `Vec::with_capacity` + `read_buf` path would be faster — not measured, not done.

### TLA+ (`specs/tla/ServiceLifecycle.tla`)

Bounds: `Docs = {0}`, `MaxGen = 2`, `MaxReq = 2`, `HiddenLimit = 3` (one tick = 10 s, so 3 ticks model the 30 s hidden
shutdown). TLC 2.19: **green, 11,912 generated / 2,337 distinct**, depth 16, 1.4 s. Liveness: `HiddenEventuallyStopped`,
`ReaperEventuallyExits` with `WF_vars` on `HideTimer`, `Stop`, `Reaped`, `ReaperExit`.

`./run.sh` with the jar (all six): DocSync 363/114, ExtRpc 848/227, LspSync 13,701/2,461, SaveWatch 6,564/1,202,
SearchCancel 126/28, ServiceLifecycle 11,912/2,337 — all "Model checking completed. No error has been found."

Two-document config (`nightly/ServiceLifecycle.two-docs.cfg`, `Docs = {0, 1}`, not run by `./run.sh` because it takes
~31 min): final revision **green, 42,509,125 generated / 4,421,745 distinct, depth 31, 30 min 52 s** (log:
`~/cache/scode-tla-nightly.log`). The single-document config keeps the CI run under the README's 10^7 convention (6 specs,
5.8 s total).

Mutation check (single-doc cfg, each mutation applied to a copy, TLC must fail, original restored — verified identical):

| Invariant / property | Mutation | TLC |
|---|---|---|
| `NoReplayWithoutRelease` | `Request` guard `sendCount = 0` → `<= 1` | violated (38 states) |
| `StaleNeverDelivered` | `BumpGen` keeps older waiters pending **and** `Reply` drops its `reqGen = gen` check | violated (130 states) |
| `QuarantineIsSticky` | `Spawn` allowed from `Quarantined` | violated (24 states) |
| `SettledOnce`, `OneProcessPerDocument` | `Close` keeps `pending` | both violated (35 states; run separately) |
| `ReaperOnlyWhenActive` | `Register` no longer sets `reaper' = TRUE` | violated (4 states) |
| `HiddenTimerBounded` | `HideTimer` guard `<` → `<=` | violated (562 states) |
| `HiddenEventuallyStopped` | no `WF_vars(Stop)` | temporal violation |
| `ReaperEventuallyExits` | `ReaperExit` disabled, or no `WF_vars(ReaperExit)` | temporal violation (both) |

Two findings from the mutation pass, fixed in the spec: (a) making `DropStale` a no-op alone is **not** detectable because
`BumpGen` already releases old waiters — the stale reply then finds no waiter; the load-bearing pair is the reader's gen
check plus `bump_gen`'s release, so the mutation breaks both. (b) `ReaperEventuallyExits` had to be
`[]([]P => <> ~reaper)`: a plain `[](P => <> ~reaper)` is falsified by a legal quarantine → release → respawn cycle in which
the timer thread never gets to observe an empty set (which the Rust code also allows).

## Reference reading (verified, cited)

- VeloFiles `ext/plugin-process/src/pool.rs:216` ("Never replay a request: a timed-out action may already have written
  files"), `lib.rs:67` ("Never wait on an uncooperative plugin in teardown"), `protocol.rs` (framed-v1 length caps, seq echo);
  `LICENSE` MIT (c) 2026 shixiaozhong. Adopted as rules; no code copied.
- darkline `crates/plugins/src/instance.rs:51-57` (`stop(fault)` drops the worker and keeps the fault until re-enable);
  `LICENSE-MIT` (c) 2026 Anomaly / `LICENSE-APACHE`. Rule only.
- OwlCommander `app/crates/owl-bridge/src/server.rs:266-282` (`respond_guarded`: `catch_unwind` → same-id error);
  `LICENSE` MIT (c) 2026 OwlCommander contributors. Pattern only.

## Residuals / assumptions

- cgroup `memory.max` is `E_UNSUPPORTED` on this box (`EBUSY`, measured); services must rely on `memtag`. A systemd
  `Delegate=`/`Slice=` of the scode app cgroup would make it work; not in scope here.
- `Ed25519Verifier` is a stub (`E_UNSUPPORTED`): no signing key on this box; downloaded bundles are refused until one exists.
- `caps` step is a verified no-op here (no capabilities held); not exercised on a privileged process.
- The ignored 60 s test excludes the libtest main thread's single voluntary switch; the measurement itself is in the test.
- `Supervisor` commit granularity: the per-commit tree is logical (ipc, child, locator, sandbox, cgroup, supervisor, fault
  suite, tla, notices/note); the first commit already carries the final `src/lib.rs` module list, so intermediate commits are
  not individually buildable — bisect across the series, not inside it.
- Assumed, not measured: reader-thread blocked-in-`recvmsg` RSS (no allocation beyond the 8-byte prefix + per-frame payload);
  `Channel::send` with fds on a non-blocking socket (only blocking sockets are used).

