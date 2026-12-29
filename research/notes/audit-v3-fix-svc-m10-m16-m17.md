# Audit v3 follow-up — `crates/scode-service` + `services/scode-acp` (`fix/svc-m10-m16-m17`)

| | |
|---|---|
| Status | done — M10 (Option 1, resolved), M16 (per-scope cancel), M17 second half (agent process group under a SIGKILLed service) landed red-first; the no-`mock` clippy gate verified clean (no change needed) |
| Owner | fix-svc-m10-m16-m17 subagent (pi `zai/glm-5.4`, terminal `t1jf`); orchestrator `t1fs` |
| Last updated | 2026-12-24 |
| Depends on | `/home/thragg/cache/audit-fix-followup-prompt.md` (F2), `research/notes/ROOT-CORE-SUMMARY.md` §16, `research/notes/audit-v3-fix-service.md`, `research/notes/audit-v3-fix-acp.md`, `research/notes/core-audit-v3-BLOCKER.md` |
| Branch / worktree | `fix/svc-m10-m16-m17` @ `/home/thragg/nsh/scode-wt-fix-svc-m10-m16-m17` (cut from `master` `2dca108`); 7 commits, no merge |

Verified = read/run on this box: Linux 6.12.90+deb13-amd64, rustix 1.1.6, systemd 257 (`systemd-run --user --scope`
works from this session), dash as `/bin/sh` (it does **not** `exec` the last command of a script: the `sh` stays the
group leader). Assumed = nothing below. Owned and touched: `crates/scode-service/**`, `services/scode-acp/**`,
`research/notes/core-audit-v3-BLOCKER.md`, this note; nothing under `docs/`, `specs/`, no UI file; `#![forbid(unsafe_code)]`
and `#![deny(missing_docs)]` untouched (no `unsafe`, no `pre_exec` anywhere in the diff).

Commands: `bash ~/cache/tmp/svc-f2-cargo.sh <args>` = the §resource guard (free ≥ 3 GiB else sleep 30 ×10,
`flock -o $TMPDIR/cargo-slot-0.lock`, `CARGO_BUILD_JOBS=2`, `CARGO_TARGET_DIR=$HOME/cache/fix-svc-m10-m16-m17-target`,
`CARGO_PROFILE_DEV_DEBUG=0`, `TMPDIR=$HOME/cache/tmp`). Root workspace commands run from the worktree root, acp
commands from `services/scode-acp`.

**Final gate (HEAD `77c5ba9`):**
`cargo fmt -p scode-service -- --check` clean · `cargo fmt --all -- --check` (acp workspace) clean ·
`cargo clippy -p scode-service --all-targets -- -D warnings` clean · `cargo clippy --all-targets -- -D warnings` (acp) clean ·
`cargo test -p scode-service --no-fail-fast`: **122 passed, 0 failed, 1 ignored** (was 102/0/1 at `2dca108`; the
ignored one is the pre-existing `f8b` 60 s context-switch delta) · `cargo test --no-fail-fast` (acp): **107 passed,
0 failed, 1 ignored** (was 103/0/1; the ignored one is the pre-existing 60 s idle variant).
No `sleep 600.4171`, `sleep 1002.5177`, mock agent, deaf agent or service process survived any run (`pgrep` after each).
Consumers of the crate built against this branch (`cargo check --all-targets`, one workspace at a time, same guard):
`scode-git`, `scode-archive`, `scode-img`, `scode-ext-host`, `scode-pdf` — exit 0 each (`~/cache/tmp/svc-f2-consumers.log`).
Red logs kept under `~/cache/tmp/svc-f2-*.log` (`m16-red2`, `m16-red-wire`, `m17-red`, `acp-red-final`).

| commit | content |
|---|---|
| `6bc7d5b` | M10 — mock mode `fd-list`; `tests/fd_inheritance.rs` |
| `dbff164` | M10 — `research/notes/core-audit-v3-BLOCKER.md` → resolved (Option 1 accepted) |
| `90d1c87` | M10 — the fd-list tests serialised (the control's un-flagged fd is inherited by any spawn of the same process meanwhile) |
| `47ebb21` | M16 — `Request.scope`, `cancel_scope`, `request_scoped`, scope-aware `CancelHook`/`CancelToken` in `run_concurrent`; mock mode `cancellable` |
| `a6ded75` | M17 — `pgid`/`pgid_clear` notices end to end in `scode-service`; mock mode `pgid` |
| `77c5ba9` | M17 — `scode-acp` reports its agent groups; `tests/pgid_notice.rs`, `tests/sleeper_agent.sh`; one flaky acp test made deterministic |

## Findings and fixes

| id | file:line (after) | fix | test | red → green |
|---|---|---|---|---|
| **4** cleanup (verify) | `crates/scode-service/src/supervisor.rs:30` (`#[cfg(feature = "mock")] use std::sync::atomic::AtomicU8;`) | nothing to fix: the import is already gated on the `mock` feature (`e1f086b`) | `cargo clippy -p scode-service --no-default-features --features host,sandbox -- -D warnings` | exit 0, no rustc warning (the three `unused workspace dependency` lines are cargo's manifest lints on the root `Cargo.toml`, pre-existing); re-run on the final tree, same result |
| **M10** (Option 1) | `crates/scode-service/tests/fd_inheritance.rs:111,147,159,182`; mock `src/bin/mock.rs:152` (`fd-list`), `:422` (`fd_table`) | the invariant "every fd the host opens is close-on-exec" is pinned by a supervisor-level probe: the mock reads `/proc/self/fd` before opening anything else and answers `{ fds: { fd: target } }` | `m10_a_service_sees_only_its_document_the_socket_and_dev_null` (a second live service, a `File`, a `UnixStream::pair`, a `pipe_with(CLOEXEC)`, a memfd, a bound `TcpListener`, an fd **received over `SCM_RIGHTS`**; file doc and memfd doc), `m10_a_file_document_too_shows_nothing_else`, `m10_the_systemd_run_wrapper_of_a_memory_limit_passes_no_descriptor_either` (skips cleanly without a user manager), `m10_the_probe_sees_a_descriptor_the_host_keeps_without_cloexec` (the control) | not a bug reproduction (by design, Option 1 verifies): on the pre-change tree the invariant already held — the service sees exactly `0 → …/a.pdf` or `/memfd:m10-doc (deleted)`, `1 → socket:[…]`, `2 → /dev/null`, with the `systemd-run --scope` wrapper too. The control proves the assertion is not void: one file opened **without** `O_CLOEXEC` shows up as `4 → …/leak.txt` (`~/cache/tmp/svc-f2-m10.log`). Two lessons pinned by `90d1c87`: with the default parallel test threads the control's un-flagged fd was inherited by the services the two sibling tests spawned at the same moment (`4 → …/m10-control-…/leak.txt`) — the invariant, observed between tests — so the file is serialised; and memfd documents are CLOEXEC only because `MemfdOptions::new()` defaults `cloexec: true` (`memfd-0.6.6/src/memfd.rs:23-28`) |
| **M16** host side | `src/wire.rs:56` (`Request.scope`), `:72` (`Request::scoped`); `src/supervisor.rs:317` (`ServiceHandle::cancel_scope`), `:903` (`Supervisor::request_scoped`) | optional `scope` on the request header (absent = today's wire bytes, `skip_serializing_if`); `cancel_scope(&str) -> bool` writes `cancel { gen, scope }` best effort like `bump_gen`'s cancel and bumps nothing; `request_scoped` issues a request under a scope | `tests/scoped_cancel.rs:113` `m16_cancel_scope_cancels_search_leaves_render_and_the_generation_alone`, `:168` wire form, `:211` queued, `:249` `bump_gen` still cancels both, `:279` unscoped cancel keeps today's semantics; lib `wire::scoped_request_carries_its_scope_and_the_plain_one_stays_as_before` (`src/wire.rs:497`) | red (host API added, child loop unchanged; `~/cache/tmp/svc-f2-m16-red2.log`): `render of another scope must complete, got Err(ReplyErrFrame { id: 2, generation: 0, error: WireError { code: Cancelled, message: "cancelled", detail: Some("cancelled before start") } })` — the `scope` was ignored, the cancel was the old "everything of generation 0" → green: search `E_CANCELLED` in < 1 200 ms, render `Ok` after its full 1 200 ms, `generation() == 0`, next scoped and plain requests served, state `Active` |
| **M16** child side | `src/child.rs:101` (`CancelToken`), `:187` (`track_scoped`), `:205` (`request_token`), `:227` (`cancel_scope`), `:248` (`register`), `:545` (the cancel branch), `:619` (queued-before-start check) | one registry of entries `(generation, scope, request id, flag, canceller)`: `run_concurrent` registers a `CancelToken` per request when it arrives (so a scoped cancel reaches a queued request), `cancel { scope }` fires only the matching entries and bumps nothing, an unscoped cancel fires every entry of the generations (all scopes), `track(gen, c)` = `track_scoped(gen, None, c)` | `tests/child_concurrent.rs:245` `m16_a_scoped_cancel_on_the_wire_cancels_only_the_matching_scope` (raw frames: `scope` at the top level of the request, `cancel {gen, scope}`, reply `{ cancelled: n }`), `:287` `hook_cancel_scope_fires_only_the_matching_scope_and_bumps_nothing` | red (`~/cache/tmp/svc-f2-m16-red-wire.log`): `render of another scope must complete: Err(ReplyErrFrame { id: 2, … detail: Some("cancelled before start") })` → green; the queued test: both queued `search` requests answered `E_CANCELLED "cancelled before start: search"`, the mock log shows only `render` dispatched |
| **M17** notices on the wire | `src/wire.rs:384` (`Notice`), `:402` (`pgid_notice`), `:409` (`pgid_clear_notice`), `:417` (`as_notice`); `src/ipc.rs` (exports); `src/channel.rs:205` (`recv_reply` skips every notice); `src/child.rs:324` (`Notices`), `:40` (`Dispatch::set_notices`), `:482` (written by the main loop) | child → host frames `{"notice":"pgid","pgid":N}` / `{"notice":"pgid_clear","pgid":N}`; a service queues them from any thread (`Notices::pgid`, `Notices::pgid_clear`), the `run_concurrent` main thread writes them in order | lib `wire::notices_are_classified_and_other_frames_are_not` (`src/wire.rs:581`), `channel::recv_reply_skips_every_notice` (`src/channel.rs:315`) | `recv_reply_skips_every_notice` red on the old one-liner (toggled back for the run): `assertion left == right failed: left: Null, right: 1` (the `pgid` frame was handed back as a reply) → green |
| **M17** host side | `src/supervisor.rs:413` (`pgids`), `:473` (`track_group`), `:491` (`forget_group`), `:462` (`kill_extra_groups`, called from every kill of the service's own group: `close`, `fault`, deadline, hidden timer, `Drop`, the reap), `:1460` (the reader dispatches `Notice::Pgid`/`PgidClear`), `:1518` (`finish` kills once more and drops the list), `:1087–1116` (`proc_stat`, `reaches`, `group_descends_from`) | reported groups get `SIGKILL` (`killpg` through safe rustix) wherever the service's own group does; **only a group led by a descendant of the service is taken** (its leader while it exists, else any member); `0`, `1`, the service's own group and the host's own group are refused whatever their ancestry; `pgid_clear` retires a group; after the reap the list is killed and dropped so a late `close()` never hits a recycled pid | `tests/pgid_notice.rs:122` SIGKILL from outside, `:147` `close()`, `:166` request deadline, `:199` supervisor drop, `:227` `pgid_clear` forgets, `:258` a non-descendant (a sleeper the test spawned), `0`, `1` and the host's own group are ignored while the service's own sleeper dies | red (`~/cache/tmp/svc-f2-m17-red.log`, child side in, host unchanged): all six `ScodeError { code: Parse, message: "unparseable reply header: {\"notice\":\"pgid\",\"pgid\":3116870}", … }` → green (`svc-f2-m17-green.log`): 0 survivors in each kill path, the retired and the foreign sleepers alive until the guard reaps them |
| **M17** `scode-acp` | `services/scode-acp/src/service.rs:145` (`TurnLog.notices`), `:313` (`Shared.notices`), `:793` (`set_notices`), `:276` (`WorkerSink::spawned` → `pgid` right after `AgentProcess::spawn`), `:878` (`pgid_clear` after `run_turn`), `:517`/`:529` (catalog probe: `pgid` then `pgid_clear`); `Session.base_env` dropped (dead after the probe read the shared env) | every agent group — a turn's agent, a catalog probe — is reported the moment it is spawned and retired once it is gone | `services/scode-acp/tests/pgid_notice.rs:153` SIGKILL, `:182` deadline fault of a `catalog` probe, `:209` `close()`, `:234` exact wire order (raw channel: `pgid` during the turn, `pgid_clear` for the same group after it, then `events` → `done`, exit 0); fixture `tests/sleeper_agent.sh` | red on the unchanged acp (`~/cache/tmp/svc-f2-acp-red-final.log`): `a SIGKILLed service: the agent's process group outlived the service: [3125949]`, `a deadline that killed the service: … outlived the service: [3125877]`, `no pgid notice (None) or no prompt reply (true) in time` → green ×4. `close()` passed before the change too: acp's own EOF shutdown kills the agent (it is the "also the close() path" assertion, not a red one) |

Also landed: mock modes `cancellable` (`src/bin/mock.rs:156`, polls `CancelHook::request_token`) and `pgid` (`:162`,
`spawn`/`claim`/`clear`/`hang`); `tests/scoped_cancel.rs`, `tests/pgid_notice.rs`, `tests/fd_inheritance.rs`
(serialised: their guards and the control's un-flagged fd are process-wide); `services/scode-acp/tests/pgid_notice.rs`
(serialised: the marker guard is box-wide) with a `RawChild` that kills the raw service on every path.

## Protocol (for the docs/TLA workstream, `fix/docs-tla-sync`)

### A. Scoped cancel (M16) — backward compatible

**Request header, host → service** (`docs/ARCHITECTURE-EXTENSIONS.md` §5.2, request frame):

```json
{"id": 7, "gen": 3, "op": "find", "params": {"q": "x"}, "scope": "search"}
```

* New optional key `scope`: a string. **Absent = today's behaviour** (`Request::new`; the bytes on the wire are
  unchanged, `skip_serializing_if = "Option::is_none"`). Present = the request belongs to that scope from the moment
  the service loop receives it (while queued) until its reply is written. A non-string `scope` is refused with
  `E_PARSE "request header: …"` (fail closed, like any other malformed field). `params` may travel in the payload
  (`payload_json`) as before; `scope` always stays in the header.

**Cancel request, scoped form:**

```json
{"id": 8, "gen": 3, "op": "cancel", "params": {"gen": 3, "scope": "search"}}
```

* Service side (`child::run_concurrent`): fires every registration whose scope equals `"search"` — a **queued**
  request of that scope is answered `E_CANCELLED`, detail `cancelled before start: search`, without being dispatched;
  a **running** one is cancelled through its `CancelToken` (the dispatch polls `hook.request_token(id)` or registers
  a canceller with `hook.track_scoped(gen, scope, …)`; what "cancelled" means for the work is the dispatch's).
  **No generation is cancelled**: requests of other scopes, queued or running, are untouched; a later request of the
  same scope under the same generation is served normally. Reply (same shape as the unscoped cancel):
  `{"id": 8, "gen": 3, "ok": true, "result": {"cancelled": <n>}}` with `n` = registrations fired.
* Unscoped cancel (`{"gen": 3}`, no `scope`) is unchanged: cancels every registration of generations `≤ 3`, all
  scopes, and marks generation 3 cancelled (the host must `bump_gen` before its next request — existing rule).
* Host API: `ServiceHandle::cancel_scope(&str) -> bool` — no `bump_gen`, waiters stay registered; written like
  `bump_gen`'s cancel (best effort, never blocks): `false` when dropped because another write is in progress or the
  socket is full, in which case the scoped work simply completes; only a broken socket faults the service.
  `Supervisor::request_scoped(handle, op, params, scope, timeout)` issues the scoped request; everything else
  (`started` notice, deadline from the start, stale-reply drop by generation) is unchanged.
* Compatibility: new host + old service binary = the old loop ignores `scope` and performs an unscoped cancel
  (over-cancellation of that generation, never an error) — in-tree services ship with the host. Old host + new
  service = no `scope` ever sent, identical to today. The synchronous loop (`child::run`) does not process scoped
  cancels (it hands `cancel` to the dispatch, as before) — scoped cancellation needs `run_concurrent`.

### B. Process-group notices (M17) — a host must understand them before a service sends them

**Service → host frames on the reply stream** (same socket as replies and the `started` notice; no `id`, `gen`, `ok`):

```json
{"notice": "pgid", "pgid": 4242}
{"notice": "pgid_clear", "pgid": 4242}
```

* `pgid` (`u32`, the group id == its leader's pid): the service spawned a process group of its own (scode-acp: the
  agent CLI of a turn, an agent probed by `catalog`), sent immediately after the spawn. `pgid_clear`: that group is
  gone (agent exited or was killed). Both are classified by `ipc::as_notice(&header) -> Option<Notice>`
  (`Started { id, gen }`, `Pgid(u32)`, `PgidClear(u32)`; a `pgid` outside `u32` is not a notice and stays a protocol
  violation). **`Channel::recv_reply()` skips all three**, so raw-frame readers need no change.
* What a host must do (`Supervisor` reader, the reference behaviour): on `pgid`, register the group **iff** a member
  of the group descends from the service process (its leader while it exists, else any surviving member); ignore
  `0`, `1`, the service's own group and the host's own group whatever their ancestry, and every group that is not a
  descendant (silently — a service must not aim the host's `killpg` anywhere else). On `pgid_clear`, forget the group.
  Send `SIGKILL` to every registered group (`killpg`) at each point the service's own group is killed: `close()`,
  every fault (non-zero exit, protocol violation, reader panic, request deadline, a `SIGKILL` from outside), the
  hidden-tab timer, and the supervisor's drop; after the service is reaped, kill them once more and drop the list, so
  a late `close()` on a stale handle can never hit a recycled pid.
* Service API: `child::Notices` (`pgid(u32)`, `pgid_clear(u32)`), `Clone + Send + Sync`, handed to the dispatch by
  `child::run_concurrent` through `Dispatch::set_notices` (default no-op). The main loop writes queued notices in
  order, before pending replies; the queue is fed from any thread. `child::run` never hands out notices: a service
  that spawns groups runs under `run_concurrent`.
* Compatibility: **new service + old host = the old reader faults the service** ("unparseable reply header") — host
  and services ship together (same crate version). Old service + new host = no notices, nothing tracked, today's
  behaviour. A sandboxed service cannot create groups at all (`setpgid`/`setsid` denied since M11), so it never
  sends these; `scode-acp` is unsandboxed by decision and is the sender.
* Limits, stated: ancestry is verified when the notice is processed; a group whose leader was already reparented
  because the service died within the notice's flight time (µs) cannot be verified and is left alone (acp's agent
  then still has stdin EOF). Between a group's natural death and the host's kill, a recycled pid could in theory be
  hit — the window is the service's death-to-kill latency (ms; `pgid_clear` is how a service closes it).

## Not reproduced / disproved

| finding | proof | code changed? |
|---|---|---|
| M10, "fds leak into services" on the current code | `tests/fd_inheritance.rs`: on the pre-change tree the three invariant tests pass (0 extra fds with a file or memfd document, a live sibling service, eight host fds and the `systemd-run --scope` wrapper) — which **is** Option 1's claim; the control shows the probe detects an un-flagged fd (`4 → …/leak.txt`). Not a bug reproduction by design; recorded as the owner decision's evidence (`research/notes/core-audit-v3-BLOCKER.md`). | test + mock mode only |
| M17 second half on the `close()` path | `m17b_host_close_takes_the_agent_group_down` passes on the unchanged acp: the socket EOF makes acp's `shutdown()` kill the agent itself. The reds are the SIGKILL, the deadline and the wire frames. | no extra change (the notices cover it anyway) |
| item 4, unused `AtomicU8` without the `mock` feature | `cargo clippy -p scode-service --no-default-features --features host,sandbox -- -D warnings` exits 0 before and after this pass; the import is `#[cfg(feature = "mock")]` since `e1f086b` | no |

## Follow-ups (outside this branch's files, or needing a decision)

1. **Docs/spec (`fix/docs-tla-sync`)**: copy §Protocol A into `docs/ARCHITECTURE-EXTENSIONS.md` §5.2 (optional `scope`
   on requests, `cancel { gen, scope }`, `ServiceHandle::cancel_scope`, `request_scoped`) and §B (the two notices, the
   descendant rule, where the host kills); `specs/tla/ServiceLifecycle.tla` gets the optional scoped cancel (no
   generation change) and the `pgid`/`pgid_clear` notices as a set of groups killed with the service. The
   `started`-notice note in `audit-v3-fix-service.md` follow-up 5 still stands.
2. **Other consumers of `scode-service`** (git, pdf, archive, img, ext-host): nothing to change — `Request::new`
   is untouched, `Dispatch::set_notices` defaults to a no-op, and their raw-frame helpers already read through
   `Channel::recv_reply()`, which now skips the two new notices as well. Verified by `cargo check --all-targets`
   of each of the five service workspaces against this branch (exit 0 each, gate line above).
3. **`scode-app` when it becomes a host**: keep the M10 invariant (open every fd close-on-exec, memfd documents
   through `MemfdOptions::new()`/`O_CLOEXEC`); use `request_scoped` + `cancel_scope` for per-kind work (zoom vs
   search); nothing else is required for the notices.
4. **Residual race (M17)**: a group whose leader is reparented before the host processes the `pgid` notice is left
   untracked. Closing it would need the host to be a child subreaper (`prctl(PR_SET_CHILD_SUBREAPER)`, unsafe, and it
   would adopt every orphan of the tree) — an owner decision if the µs window ever matters.
5. **acp and scoped cancels**: acp's turn canceller is registered per generation (`track`); a host that wants to
   cancel one turn by scope would need acp to `track_scoped(.., Some("turn"), ..)`. Not asked for; the API is there.
6. **`Supervisor::request_scoped`** has no `request_default_scoped` twin; add it with the first caller.
7. **Test hygiene outside this branch**: `services/scode-acp/tests/audit_v3.rs` `deaf_sleepers()` counts every
   `sleep 1000.7319` on the box (box-wide marker); a second user of `deaf_agent.sh` in a parallel test would perturb
   it — the new fixture uses its own marker (`tests/sleeper_agent.sh`, `1002.5177`).
