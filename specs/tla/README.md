# TLA+ specifications

Specs for concurrency/persistence boundaries, written before the code. See the workflow in
[docs/prd/120-testing-and-tla.md](../../docs/prd/120-testing-and-tla.md).

| Spec | Models | Status |
|---|---|---|
| `DocSync.tla` | shadow mirror → revision → LSP sync | TLC green (MaxLen=3, MaxRev=4) — 363 generated / 114 distinct |
| `SaveWatch.tla` | save vs external write vs conflict consent | TLC green (MaxRev=4) — 932 generated / 283 distinct |
| `LspSync.tla` | open/change/request/cancel/apply, close | TLC green (MaxVer=3, 2 reqs) — 13,701 generated / 2,461 distinct |
| `ExtRpc.tla` | host/extension calls, timeouts, restart | TLC green (MaxId=3) — 848 generated / 227 distinct |
| `SearchCancel.tla` | search workers, cancellation, stale results | TLC green (MaxQueue=2, Workers=2, MaxGen=2) — 126 generated / 28 distinct |
| `ServiceLifecycle.tla` | C3 service spawn/request/reply, `started` notice and deadline, gen cancel (waiters released by the host, cancel answered by the service loop), scoped cancel (no generation change, other scopes untouched), reported process groups killed with the service, hide timer, close, crash/deadline quarantine, spawn failure, explicit release, self-exiting reaper | TLC green (Docs={0}, MaxGen=2, MaxReq=2, HiddenLimit=3) — 1,734,249 generated / 205,240 distinct, 45 s (2026-12-24 pass 2; pass 1: 35,487 / 6,212; before: 11,912 / 2,337); two-document nightly config in `nightly/` (tractable on the pass-1 model only) |
| `AcpApproval.tla` | C3 ACP turn: permission request (resolved targets) → auto-allow / deny / ask (no target → ask) → one answer → resume; updates and queued requests while a request is open; elicitation; cancel; finish; the agent's reported process group dies with the turn even when the service is killed (`services/scode-acp`) | TLC green (no constants) — 12,604 generated / 4,040 distinct (2026-12-24 pass 2; pass 1: 5,428 / 2,882; before: 66 / 40) |
| `AcpCatalog.tla` | ACP catalog probe: spawn → running → success | crash | deadline kill; no cache, no prewarm | TLC green (Timeout=3, MaxClock=5) — 40 generated / 24 distinct |

## Run

```sh
# requires Java 17+; tla2tools.jar from https://github.com/tlaplus/tlaplus/releases
cd specs/tla && ./run.sh          # or tools/tla/run.sh from the repo root
```

Last run: 2026-12-14, tla2tools 2.19, Java 21, all four configs green. 2026-12-23: `./run.sh` with the two ACP specs added, 8/8 configs green (tla2tools 2.19, Java 21). 2026-12-24: `./run.sh` after the audit v3 docs/spec sync (`research/notes/audit-v3-fix-docs-tla-sync.md`), 8/8 green — `ServiceLifecycle` and `AcpApproval` re-modelled to the merged `scode-service` / `scode-acp` code (pass 1: started/deadline, loop-level cancel, spawn failure, resolved targets, queued requests; pass 2: scoped cancel, reported process groups, agent group cleanup), 21 mutations killed (`MUTATION.md`). The 2026-12-14 pass replaced
vacuous invariants in all four specs (`SendWasSynced`, `NoUnconsentedOverwrite`,
`AppliedWasAnswered`, `AppliedNotTimedOut`); mutation-check them before trusting a green run.

CI: `tools/tla/run.sh` runs every `*.cfg` and fails on violations. Nightly uses larger constants.

## Conventions

- Actions are named after the Rust function they model (`Observe`, `ApplyLocal`, `DidChange`,
  `Cancel`, `Apply`).
- Every action has a traceability row in the PR that introduced it; property tests mirror actions.
- Bounds stay small enough for TLC (< 10^7 states); expand only in nightly configs.
- Invariants are safety; fairness/liveness use `WF_vars` and `~>` properties sparingly.
- A spec change requires a mutation check: break the invariant, confirm TLC fails.

## Traceability

| Spec action | Rust | Property test |
|---|---|---|
| `Observe` | `scode_doc::ShadowDoc::observe` | `observe_props` |
| `Drain`/`Resync` | `ShadowDoc::apply_local`, `resync` | `delta_props` |
| `DidChange` | `scode_lsp::sync::did_change` | `sync_versions` |
| `Apply` | `scode_lsp::features::apply_response` | `stale_apply` |
| `Save`/`ExternalWrite` | `scode_workspace::save`, `watcher` | `conflict_props` |
| `Issue`/`Timeout` | `scode_ext::host::call` | `at_most_once` |
| `Cancel`/`DropStale` | `scode_search::cancel::CancelToken::cancel` / `text::search_text` sink check | `cancel_props` |
| `Spawn`/`Register`/`SpawnFail` | `scode_service::supervisor::Supervisor::spawn` / `register` / `spawn` + `discard` | `fault_suite::f8_zero_idle_processes_threads_and_reaper`, `tests/audit_v3.rs::m8_a_reader_thread_that_cannot_start_removes_the_service_and_kills_the_child` |
| `Request`/`Started`/`Reply` | `Supervisor::request` / `ipc::started_notice` / reader thread `read_loop` | `fault_suite::echo_inline_pixels_and_fd0_document`, `ipc_props`, `tests/audit_v3.rs::m14_request_deadline_starts_when_the_service_starts_the_job` |
| `BumpGen`/`CancelNotice`/`DropStale` | `ServiceHandle::bump_gen` / `child::run_concurrent` cancel arm (`CancelHook`) / `read_loop` stale check | `fault_suite::f7_gen_bump_drops_stale_reply_and_answers_new_gen`, `tests/audit_v3.rs::m12_bump_gen_never_blocks_on_a_full_socket` |
| `Request` (scoped) /`CancelScope` | `Supervisor::request_scoped` / `ServiceHandle::cancel_scope` → `child::run_concurrent` `cancel { gen, scope }` (`CancelHook::cancel_scope`, `track_scoped`) | `tests/scoped_cancel.rs::m16_cancel_scope_cancels_search_leaves_render_and_the_generation_alone`, `tests/child_concurrent.rs::m16_a_scoped_cancel_on_the_wire_cancels_only_the_matching_scope` |
| `Pgid`/`PgidClear` | reader thread `Notice::Pgid`/`PgidClear` → `Supervisor::track_group`/`forget_group`; `kill_extra_groups` on close/fault/deadline/drop | `tests/pgid_notice.rs` (`m17b_*`: SIGKILL from outside, `close()`, deadline, drop, `pgid_clear`, non-descendant ignored) |
| `Hide`/`HideTimer`/`Show`/`Stop` | `Supervisor::hide` / `timer_main` / `show` / `close` | `fault_suite::hidden_timer_stops_service_and_show_cancels` |
| `Close`/`Reaped` | `Supervisor::close` / `reader_main` → `finish` | `fault_suite::f5_ignore_eof_is_killed_after_grace_and_reaped`, `f6_spawn_child_group_is_killed_on_close` |
| `Crash`/`Timeout` | `fault(.., Fault::Exit | Fault::Deadline, ..)` | `fault_suite::f4_crash_answers_each_waiter_once_never_replays_and_stays_quarantined`, `f1_hang_deadline_kills_group_and_quarantines` |
| `ReleaseQuarantine` | `Supervisor::release_quarantine` | `fault_suite::f4_crash_answers_each_waiter_once_never_replays_and_stays_quarantined` |
| `ReaperStart`/`ReaperExit` | `register`/`ensure_timer` / `timer_main` exit | `fault_suite::f8_zero_idle_processes_threads_and_reaper`, `f8b_idle_supervisor_has_zero_voluntary_context_switches` (`-- --ignored`) |
| `RequestPermission`/`Deny`/`AutoAllow`/`Ask` | `scode_acp::turn::TurnDriver::on_permission` → `scode_acp::permission::evaluate` (`decide`, `resolve`) | `permission::tests`, `service_suite::outside_root_targets_are_denied_without_asking`, `service_suite::auto_approve_only_short_circuits_the_ask`, `tests/audit_v3.rs::h8_*` |
| `QueueRequest`/`UpdateWhileOpen`/`OpenQueued` | `TurnDriver::open` (queue) / `on_prompting` (`Incoming::Update` applied, unknown requests answered) / `answered` → `open` | `tests/audit_v3.rs::h7_1_updates_while_a_permission_request_is_open_are_applied_not_fatal`, `h7_2_a_second_request_while_one_is_open_is_queued_not_fatal` |
| `ServiceKilled`/`AgentExit` | the service dies (SIGKILL, deadline, drop) → the host kills the reported agent group (`WorkerSink::spawned` → `Notices::pgid`) / the agent exits mid-turn (`pgid_clear`) | `services/scode-acp/tests/pgid_notice.rs` (`m17b_*`: 0 survivors on every path) |
