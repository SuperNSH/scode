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
| `ServiceLifecycle.tla` | C3 service spawn/request/reply, gen cancel, hide timer, close, crash/deadline quarantine, explicit release, self-exiting reaper | TLC green (Docs={0}, MaxGen=2, MaxReq=2, HiddenLimit=3) — 11,912 generated / 2,337 distinct; two-document nightly config in `nightly/` |
| `AcpApproval.tla` | C3 ACP turn: permission request → auto-allow / deny / ask → one answer → resume; elicitation; cancel; finish (`services/scode-acp`) | TLC green (no constants) — 66 generated / 40 distinct |
| `AcpCatalog.tla` | ACP catalog probe: spawn → running → success | crash | deadline kill; no cache, no prewarm | TLC green (Timeout=3, MaxClock=5) — 40 generated / 24 distinct |

## Run

```sh
# requires Java 17+; tla2tools.jar from https://github.com/tlaplus/tlaplus/releases
cd specs/tla && ./run.sh          # or tools/tla/run.sh from the repo root
```

Last run: 2026-12-14, tla2tools 2.19, Java 21, all four configs green. 2026-12-23: `./run.sh` with the two ACP specs added, 8/8 configs green (tla2tools 2.19, Java 21). The 2026-12-14 pass replaced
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
| `Spawn`/`Register` | `scode_service::supervisor::Supervisor::spawn` / `register` | `fault_suite::f8_zero_idle_processes_threads_and_reaper` |
| `Request`/`Reply` | `Supervisor::request` / reader thread `read_loop` | `fault_suite::echo_inline_pixels_and_fd0_document`, `ipc_props` |
| `BumpGen`/`DropStale` | `ServiceHandle::bump_gen` / `read_loop` stale check | `fault_suite::f7_gen_bump_drops_stale_reply_and_answers_new_gen` |
| `Hide`/`HideTimer`/`Show`/`Stop` | `Supervisor::hide` / `timer_main` / `show` / `close` | `fault_suite::hidden_timer_stops_service_and_show_cancels` |
| `Close`/`Reaped` | `Supervisor::close` / `reader_main` → `finish` | `fault_suite::f5_ignore_eof_is_killed_after_grace_and_reaped`, `f6_spawn_child_group_is_killed_on_close` |
| `Crash`/`Timeout` | `fault(.., Fault::Exit | Fault::Deadline, ..)` | `fault_suite::f4_crash_answers_each_waiter_once_never_replays_and_stays_quarantined`, `f1_hang_deadline_kills_group_and_quarantines` |
| `ReleaseQuarantine` | `Supervisor::release_quarantine` | `fault_suite::f4_crash_answers_each_waiter_once_never_replays_and_stays_quarantined` |
| `ReaperStart`/`ReaperExit` | `register`/`ensure_timer` / `timer_main` exit | `fault_suite::f8_zero_idle_processes_threads_and_reaper`, `f8b_idle_supervisor_has_zero_voluntary_context_switches` (`-- --ignored`) |
| `RequestPermission`/`Deny`/`AutoAllow`/`Ask` | `scode_acp::turn::TurnDriver::on_permission` → `scode_acp::permission::evaluate` | `permission::tests`, `service_suite::outside_root_targets_are_denied_without_asking`, `service_suite::auto_approve_only_short_circuits_the_ask` |
