# Audit v3 fix pass — `crates/scode-service` (`fix/service`)

| | |
|---|---|
| Status | done — H3, M8, M9, M10 (safe part), M11, M12, M13, M14, M15 and the four svc LOWs fixed red-first; M16 and the hide-timer race not done (see below) |
| Owner | fix-service subagent (pi `zai/glm-5.4` thinking medium, terminal `fix-service`); orchestrator `t1fs` |
| Last updated | 2026-12-24 |
| Depends on | `/home/thragg/cache/audit-opus.md` (H3, M8–M16, svc LOWs), `/home/thragg/cache/audit-fix-orch-prompt.md` §0/§2, `research/notes/core-service.md`, `research/notes/core-audit-fix-a.md` |
| Branch / worktree | `fix/service` @ `/home/thragg/nsh/scode-wt-fix-service` (cut from `master` `daaa30d`); 10 commits, no merge |

Verified = read/run on this box: **Linux 6.12.90+deb13-amd64, x86_64, Landlock ABI 6** (`SandboxReport.scopes = 0x3`), systemd 257
(`systemd-run --user --scope` works from this session), rustix 1.1.6, seccompiler 0.4.0, landlock 0.4.8. Assumed = not run.
Owned and touched: `crates/scode-service/**` and `research/notes/core-audit-v3-BLOCKER.md` only; nothing under `docs/`, `specs/`,
`references/`, no UI files; `#![forbid(unsafe_code)]` and `#![deny(missing_docs)]` untouched (no `unsafe` in `src/`).

Commands: `bash ~/cache/fix-service-cargo.sh <args>` = the §2 guard (free ≥ 3 GiB, `flock $TMPDIR/cargo-slot-0.lock`,
`CARGO_BUILD_JOBS=2`, `CARGO_TARGET_DIR=$HOME/cache/fix-service-target`, `CARGO_PROFILE_DEV_DEBUG=0`, `TMPDIR=$HOME/cache/tmp`).

**Final gate:** `cargo fmt --check` (whole workspace) clean · `cargo clippy -p scode-service --all-targets -- -D warnings` clean ·
`cargo test -p scode-service --no-fail-fast`: **101 passed, 0 failed, 1 ignored** (the pre-existing `f8b` 60 s context-switch delta).

| test binary | passed | ignored |
|---|---|---|
| lib unit tests | 21 | 0 |
| `tests/audit_v3.rs` (new) | 17 | 0 |
| `tests/fault_suite.rs` | 17 | 1 |
| `tests/review_channel.rs` | 10 | 0 |
| `tests/review_supervisor.rs` | 9 | 0 |
| `tests/ipc_props.rs` | 8 | 0 |
| `tests/child_concurrent.rs` | 5 | 0 |
| `tests/review_sandbox.rs` | 4 | 0 |
| `tests/child_loop.rs`, `tests/review_cgroup.rs`, `tests/review_fuzz.rs`, `tests/sandbox_linux.rs` | 3 + 3 + 3 + 1 | 0 |

## H3 — payload JSON: the public API services build on

Services that use `child::run` / `child::run_concurrent` and `Supervisor::request` need **no change**: a request whose `params` do not
fit the 64 KiB header and an ok reply whose `result` does not fit travel in the frame **payload** (cap `Limits.max_payload`, 256 MiB by
default) and are put back before dispatch / delivery. The per-service 64 KiB header budgets can go.

| API | Where | Contract |
|---|---|---|
| `ipc::PAYLOAD_JSON` (= `"payload_json"`) | `src/frame.rs:30` | Header key naming the field that travels in the payload as UTF-8 JSON (`"params"` of a request, `"result"` of an ok reply). The named field is then **absent** from the header. |
| `Frame::with_json_field(header: Value, field: &str, limits: &Limits) -> ScodeResult<Frame>` | `src/frame.rs:114` | Builds the frame: a header that fits stays whole with an empty payload; otherwise `field` is moved into the payload. A header carrying `pixels` never splits (its payload is the pixels): an oversized one is `E_PARSE` ("header_len N exceeds 65536"). Same for a header without `field`. |
| `Frame::reassemble(&mut self) -> Result<(), FrameError>` | `src/frame.rs:150` | Undoes it: parses the payload as JSON into the named field, clears the payload; a frame without the marker is untouched; a field present in both header and payload, or non-JSON payload, is `E_PARSE`. |
| `ipc::MAX_ERROR_MESSAGE` = 4096, `ipc::MAX_ERROR_DETAIL` = 16 384, `WireError::capped()` | `src/wire.rs:79-88` | The child loop cuts every error reply to these byte lengths (character boundaries), **keeping the code**. 6× JSON escaping of control characters can still overflow the header; then the fallback below fires. |
| Fallback reply | `src/child.rs:421` (`write_outcome`) | Any reply that still cannot be encoded (nothing has been written at that point) is replaced by `{"ok":false,"error":{"code":"E_UNSUPPORTED","message":"reply too large","detail":"<original code>: <first 256 bytes> (<encode error>)"}}` with the same `id`/`gen`. The service stays up. |
| Host request path | `src/supervisor.rs:821` | `Supervisor::request` frames via `Frame::with_json_field(.., "params", ..)`; an unframable request (only a > 64 KiB `Op::Custom` name can be) returns `E_PARSE` to the caller, removes nothing, faults nothing. |
| Host reply path | `src/supervisor.rs:1288` | The reader reassembles before `Reply::from_header`; the pixel contract still holds (`inline`: `w*h*4 == payload_len`; `shm`: empty payload). |
| `Channel::recv_reply()` | `src/channel.rs:204` | For hosts/tests that read frames themselves: the next frame that is not a `started` notice. |

What a service author must know: (1) **pixel replies** (`inline` or `shm`) carry no payload JSON, so their `result` must fit 64 KiB — keep
it small or the host gets `E_UNSUPPORTED "reply too large"` while the service stays healthy; (2) **error replies** keep their code and the
first 4 KiB / 16 KiB of message / detail; put anything longer in an ok reply's `result`; (3) never hand-build a header with `payload_json`
yourself — `child::run*` and `Supervisor::request` own it.

## Findings and fixes

| id | file:line (after) | fix | test | red → green |
|---|---|---|---|---|
| **H3** request too large | `src/frame.rs:30,114,150`; `src/supervisor.rs:821` | `Frame::with_json_field(.., "params", ..)`: params over the header cap travel in the payload; an unframable request is `E_PARSE` to the caller, no `fault()`, key not quarantined | `tests/audit_v3.rs` `h3_oversized_request_is_answered_not_faulted` (70 KB prompt, mock `echo`) | red: `ScodeError { code: Io, message: "request write: E_PARSE: header_len 70064 exceeds 65536" }; state Quarantined { reason: "write failed: …" }` → green: `Ok`, `result.params.prompt` 70 000 bytes, `Active`, no quarantine |
| **H3** ok reply too large | `src/child.rs:421` (`write_outcome`), `:458` (`send_answer`), `:635` (`parse_request`); `src/supervisor.rs:1288` | ok reply without pixels: result over the cap travels in the payload (both loops); with pixels: short `E_UNSUPPORTED "reply too large"` for the same id/gen instead of a dropped reply | `h3_oversized_ok_reply_travels_in_the_payload` (200 KB blob); `h3_oversized_ok_reply_with_pixels_is_e_unsupported_and_the_service_stays_healthy` (mock `big-pixel-reply`, then a small request) | red: `Timeout "deadline" deadline:2000; Quarantined { reason: "deadline 2000 ms" }` (reply dropped, host waited 2 s then killed) → green: 200 000-byte result delivered in 0.07 s; pixel case: `E_UNSUPPORTED "reply too large"` in < 1 s, `Active`, next request ok |
| **H3** error reply too large | `src/wire.rs:79-88` (`capped`); `src/child.rs:421` | message/detail cut to 4 KiB/16 KiB keeping the code; still-unencodable (control-char 6× escape) → the fallback reply; no more `EXIT_SOCKET` | `h3_oversized_plain_error_reply_is_capped_and_keeps_its_code` (mock `big-error`); `h3_oversized_error_reply_is_e_unsupported_and_the_service_stays_healthy` (mock `big-error-hostile`) | red: `Cancelled "service faulted" exit code 1; Quarantined { reason: "exit code 1" }` (service exited) → green: `E_NOT_FOUND` with message 4096 / detail 16 384 bytes, `Active`; hostile: `E_UNSUPPORTED "reply too large"` then a small `E_IO` reply, `Active` |
| **M8** thread start deadlock | `src/supervisor.rs:980` (`spawn_thread`), `:997` (`ensure_timer`), `:531` (`ThreadGuard::exiting_after`), `:782` (`discard`) | counter raised by the spawner under its own lock, undone there on failure; the lowering guard is created only inside the running thread, so the closure std drops on failure takes no lock; after releasing the lock `spawn()` removes the service, kills + reaps the child (or hands it to the running reader via `closing`/`shutdown_read`/wake), leaves the key free and unquarantined, returns `E_IO "start reader/timer thread …"` | `m8_a_reader_thread_that_cannot_start_removes_the_service_and_kills_the_child`, `m8_a_timer_thread_…` (seam `supervisor::fail_thread_spawns`, `mock` feature: `Builder::stack_size(1 << 47)` makes `spawn` fail with a real `EAGAIN`) | red: `spawn() deadlocked when a supervisor thread could not start` (watchdog, both variants) → green: `E_IO` naming the thread, `active 0`, threads 0, child dead, key reusable, nothing quarantined |
| **M9** EINTR | `src/channel.rs:289` (`retry_on_intr`), `:106` (sendmsg), `:218` (recvmsg); `src/supervisor.rs:1247` (poll); `src/child.rs:254` (poll); wake-pipe writes | `poll`, `sendmsg`, `recvmsg` and the wake writes retry on `EINTR` (rustix does not: `backend/libc/event/syscalls.rs:135` uses `ret_c_int`) | `m9_channel_recv_retries_on_eintr` (real `rt_sigaction` without `SA_RESTART` + thread-directed `tgkill` SIGALRM, x86_64 asm in the test); `m9_supervisor_reader_survives_eintr_in_poll`; `m9_concurrent_child_loop_survives_eintr_in_poll` | red: `recv must not fail on EINTR: Io "Interrupted system call (os error 4)"`; `scode-service: poll: Interrupted system call` → child exits 1 / `Broken pipe`; supervisor: `Cancelled "service faulted", "killed by signal 9"` → green ×3 |
| **M10** CMSG_CLOEXEC | `src/channel.rs:224` | `RecvFlags::CMSG_CLOEXEC` on every `recvmsg` (rustix passes flags through untouched: `backend/libc/net/syscalls.rs:191-217`) | `tests/review_channel.rs` `b9_received_fds_are_close_on_exec_and_do_not_leak_into_children` (received memfd, then `ls -l /proc/self/fd` in a child) | red: `the received memfd leaked through exec: 4 -> /memfd:review-0 (deleted)` → green. Pre-exec closing of other fds: `research/notes/core-audit-v3-BLOCKER.md` |
| **M11** sandbox gaps | `src/sandbox/linux.rs:288` (`deny_parser_escalation`), `:263` (`only_self`), `:438` (Landlock scopes), `:200` (`SandboxReport.scopes`) | always-on seccomp deny: `setpgid`, `tkill`, `rt_sigqueueinfo`, `rt_tgsigqueueinfo`, `pidfd_send_signal`, `utime/utimes/utimensat/futimesat`, `chmod/fchmod/fchmodat/fchmodat2`, `chown/fchown/lchown/fchownat`, `setxattr/lsetxattr/fsetxattr`, `removexattr/lremovexattr/fremovexattr`, `truncate` (path); `kill` only to pid 0 or self, `tgkill` only to own tgid, `prlimit64` only to 0/self (deny rules on `arg0`, Dword); every entry under its x32 twin; Landlock `Scope::AbstractUnixSocket + Signal` from ABI 6 | `tests/sandbox_linux.rs` (mock `sandbox-selftest` probes: chmod, chownat, utimensat, fchmod/fchown/futimensat on fd 0, setpgid, kill self, prlimit self, scopes); `tests/review_sandbox.rs` `d1` raw syscalls inside the sandbox: setpgid, kill/tgkill/prlimit64 parent vs self, truncate, fchmodat, utimensat, x32 kill | red (mock, inside the sandbox): `{"chmod":{"ok":"()"},"metadata":"chownat=Ok(()) utimensat=Ok(())","fchmod":{"ok":"()"},"fchown":{"ok":"()"},"futimensat":{"ok":"()"},"setpgid":{"ok":"()"},"kill_self":{"ok":"()"},"prlimit_self":"Rlimit{..}"}`; raw: `raw_setpgid ok 0, raw_kill_parent ok 0, raw_tgkill_parent ok 0, raw_prlimit_parent ok 0, raw_fchmodat ok 0, raw_utimensat ok 0, raw_truncate errno 13 (Landlock only), raw_x32_kill errno 38` → green: all `errno 1` / `permitted`, self-directed calls ok, `scopes 3`, `landlock_abi 6` |
| **M12** blocking `bump_gen` | `src/channel.rs:134` (`try_send_frame`), `src/supervisor.rs:284` | cancel notice via `try_send_frame`: `try_lock` on the writer, `MSG_DONTWAIT|MSG_NOSIGNAL`, one buffer → one socket-buffer chunk, so whole-or-nothing; "no room" / "write in progress" drops the cancel (best effort; stale replies are dropped by the reader anyway); only a real write error faults, never a closing service | `m12_bump_gen_never_blocks_on_a_full_socket` (mock `hang`, 24 × 50 KB requests fill the 208 KiB socket, then `bump_gen`) | red: `bump_gen blocked on a full socket: the waiters were released but the caller hung` → green: returns within the watchdog |
| **M13** memory limit | `src/cgroup.rs` (rewritten: `MemoryScope`, `probe`, `available`, `prefix`, `bus_env`); `src/supervisor.rs:559` (probe at `new`), `:664` (wrapped spawn) | `CgroupV2` gone. `Supervisor::new` probes `systemd-run --user --scope --quiet --collect -- /bin/true` once (≤ 5 s): `MemoryLimitStatus::Applied("systemd-run --user --scope MemoryMax=N")` or `MemtagOnly(reason)`; every spawn runs `systemd-run --user --scope --quiet --collect --unit scode-<id>-<pid>-<n> -p MemoryMax=N -- <service> --sandbox … <args>` (same process group, fds 0/1/2, exit status; only `XDG_RUNTIME_DIR`/`DBUS_SESSION_BUS_ADDRESS` forwarded). Never a refused spawn | `tests/review_cgroup.rs` e1 (enforced: `.scope` cgroup, `memory.max 67108864`), e2 (missing wrapper → reason, `Disabled` without config, prefix argv), e3 (close kills the scoped service) — all skip cleanly when the user manager is unreachable; `fault_suite` `f10` (which asserted the old `EBUSY`) replaced by them | red (old helper, `core-service.md`): `cgroup v2 … EBUSY`, f10 asserted `created == false` → green: `Applied("systemd-run --user --scope MemoryMax=67108864")`, service cgroup `user.slice/user-1000.slice/user@1000.service/app.slice/scode-scode-mock-service-2835758-0.scope`, `memory.max 67108864` |
| **M14** deadline vs queue time | `src/wire.rs:347` (`started_notice`), `:353` (`as_started_notice`); `src/child.rs:268` (`run_on`), `:390` (worker → main thread); `src/supervisor.rs:327` (`mark_started`), `:337` (`deadline`), `:1291` (reader); `src/channel.rs:204` (`recv_reply`) | both child loops write `{"id","gen","started":true}` right before dispatch; the reader marks the waiter and the deadline counts from then; services that do not announce keep the old "from the write" semantics; `Supervisor::request` doc updated | `m14_request_deadline_starts_when_the_service_starts_the_job` (mock `slow --slow-ms 600`; second request queued at 100 ms with a 900 ms deadline) | red: `Timeout "deadline" deadline:900` (queued request timed out at 100 + 900 ms while the service was still busy) → green: ok after ≥ 1.0 s (600 ms queue + 600 ms job), service `Active` |
| **M15** quarantine key | `src/supervisor.rs:110` (`Subject`), `:159` (`Launch::identity`), `:175` (`Launch::with_identity`), `:633` (key from identity); `ServiceKey.doc` → `ServiceKey.subject` | explicit identity (e.g. package hash) replaces `dev:ino` in the key and the one-process-per-key check; default unchanged | `m15_quarantine_sticks_for_an_explicit_identity_across_fresh_memfds` (crash on memfd A → memfd B with the same identity refused `E_PERMISSION`; after release a third one runs, a fourth is `E_CONFLICT`, another identity is another key); `m15_without_identity_the_document_fd_is_the_key` | red (reproduction on the live API): `a fresh memfd (new inode) laundered the quarantine: the faulting service type restarted` → green |
| LOW `ok:false` + result | `src/wire.rs:323` (`Reply::from_header`), custom `Deserialize` | strict: `ok:true` needs `result`, no `error`; `ok:false` is an error reply (stray `result` ignored); non-bool/missing `ok` refused; untagged wire form kept | lib `ipc::wire::tests::ok_false_with_a_result_is_an_error_reply` | red: `ok:false parsed as success: Ok(ReplyOkFrame { ok: false, result: {"pages": 1}, .. })` → green |
| LOW versions as text | `src/locator.rs:212` (`version_key`) | dot components compared numerically when both are numbers, else as text | lib `locator::tests::newest_version_is_numeric_not_lexical` | red: `versions sorted as text: 1.10.0 must be newer than 1.9.0` → green |
| LOW `~` font dirs | `src/sandbox.rs:40` (default `font_dirs` empty), `:73` (`expand_font_dirs`: `~` dropped without `$HOME`) | default policy names no font dirs; `DEFAULT_FONT_DIRS`/`default_font_dirs()` are the explicit grant; never a relative path | `low_tilde_font_dirs_never_resolve_against_the_cwd` (child process with the environment cleared); lib `sandbox::tests::tilde_entries_expand_with_home_and_are_dropped_without` | red: `the default policy must not name font dirs: ["/usr/share/fonts", "/usr/local/share/fonts", "~/.fonts", "~/.local/share/fonts"]` → green |
| LOW request/close race | `src/supervisor.rs:830` (state lock across check + waiter insert), `:856` (write failure while `closing` → `E_CANCELLED "service closed"`, no `fault`) | a request that slips past a close is answered "service closed", never a write fault that quarantines the key | `low_request_racing_close_never_quarantines_the_key` (full socket, a request stuck in `send`, then `close()`) | red: `Err(Io "request write: E_IO: Broken pipe (os error 32)")` → then `fault`/quarantine of a closed key → green: `Cancelled "service closed"`, `Closed`, no quarantine |

Also landed with the red tests (scaffolding, not fixes): mock modes `big-reply`, `big-pixel-reply`, `big-error`, `big-error-hostile`;
`sandbox-selftest` probes `process_probes`/`fd0_probes`/`chmod`/`metadata` (the probe dir fd is opened before the sandbox, as a service
could have opened a directory it was handed); `tests/review_channel.rs` now serialises every test (the fd-count probes read baselines
perturbed by the unserialised ones: `fd leak: baseline 7, now 5`); `tests/child_loop.rs` and `tests/child_concurrent.rs` read replies
through `Channel::recv_reply`.

## Not reproduced / disproved

| finding | proof | code changed? |
|---|---|---|
| LOW hide-timer race (`supervisor.rs:770-780` before: `hide()` arms the timer on a non-Active service; the timer thread's `close()` can land after `show()`) | `tests/audit_v3.rs::low_show_racing_the_hidden_timer_keeps_the_service` — 300 rounds of `hide(); show();` with `hidden_shutdown = 0`, then 20 ms to let a wrong close land: **passed on the pre-fix code** (0 wrongly closed services; the timer thread wakes from a condvar, locks the global state and the service's timers, while the main thread reaches `show()` in well under a microsecond, so `show()` always wins on this box). The arming on a non-Active state is harmless by inspection (`close()` on a quarantined/closed service is idempotent). Left as is per the red-first rule. | no |
| M10, "rustix already sets `MSG_CMSG_CLOEXEC`" (checked before writing the fix) | disproved by reading rustix 1.1.6 `backend/libc/net/syscalls.rs:191-217` (flags passed through) **and** by the red run of `b9` (`4 -> /memfd:review-0 (deleted)` visible in a child) | yes (one line) |
| M11 `truncate(2)` "on any file" | on this host (ABI 6) Landlock already denies it (`raw_truncate errno 13` pre-fix); the seccomp entry is for ABI < 3 and turns it into `errno 1` | yes (defence for older kernels; the probe asserts `errno 1`) |

## Follow-ups (outside this crate, or needing a decision)

1. **Wave 2 services — raw-frame tests and budgets.** Three test helpers read the service socket directly and will now meet a
   `started` notice as the first frame: `services/scode-git/tests/lifecycle.rs:203`, `services/scode-archive/tests/lifecycle.rs:157`,
   `services/scode-ext-host/tests/common/mod.rs:338` — switch them to `Channel::recv_reply()` (or skip `ipc::as_started_notice`
   frames). Header budgets that can be dropped now that results travel in the payload: `services/scode-acp/src/service.rs:55`
   (`fit_to_budget`), `services/scode-archive/src/caps.rs` `HEADER_BUDGET` (`service.rs:67`), the pdf/img `open`/`tiles` caps of the
   H3 table — per the Wave 2 briefs.
2. **M16 cancel per kind of work** — not done ("only if clean"): it needs a protocol addition (a lane/kind on requests and on
   `cancel`, `CancelHook` keyed by `(generation, kind)`) and a caller in `scode-app` that issues per-kind cancels; without the
   consumer the design would be speculative. Today's semantics stand: `bump_gen` cancels everything of the older generation.
3. **Font dirs for font-rendering services.** `SandboxPolicy::default()` no longer names any font dir. A host that spawns
   `scode-pdf`/`scode-img` must pass `SandboxPolicy::with_font_dirs(scode_service::sandbox::default_font_dirs())` (or explicit absolute
   dirs) in `SupervisorConfig::sandbox`; both services already default their own policy to `font_dirs: []`
   (`services/scode-pdf/src/main.rs:49`, `services/scode-img/src/main.rs:67`), so nothing in the repo changes behaviour today.
4. **Pre-exec fd closing (M10, unsafe part)** — `research/notes/core-audit-v3-BLOCKER.md`: options are "keep the host's
   everything-CLOEXEC invariant" or a tiny helper crate with `pre_exec` + `close_range(2)`; owner decision.
5. **Docs/spec** (not editable in this pass): `docs/ARCHITECTURE-EXTENSIONS.md` §5.2 should describe `payload_json`, the `started`
   notice, `started`-based deadlines and the `E_UNSUPPORTED "reply too large"` fallback; `specs/tla/ServiceLifecycle.tla` models the
   deadline from the write and has no spawn-failure path — re-run TLC after the doc owner updates the spec (the orchestrator gate).
6. **Memory-limit scope at runtime.** If the user manager disappears between `Supervisor::new` and a spawn, `systemd-run` exits 1 before
   exec'ing the service and the key is quarantined with `exit code 1` (the service's stderr is null). Detecting "wrapper failed, service
   never started" would need the wrapper's stderr; left out to keep the spawn path unchanged.
