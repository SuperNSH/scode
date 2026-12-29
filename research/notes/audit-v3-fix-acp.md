# Audit v3 fix pass — `services/scode-acp` (`fix/acp`)

| | |
|---|---|
| Status | done — H8, H4+M18, H7, H6 fixed red-first; acp side of H3, M17, M19, M20 and the acp LOWs verified red-first then fixed; one LOW (event copies) fixed by construction; M17's "service SIGKILLed" half is a follow-up |
| Owner | fix-acp subagent (pi `zai/glm-5.4` thinking medium, terminal `t1g3`); orchestrator `t1fs` |
| Last updated | 2026-12-24 |
| Depends on | `/home/thragg/cache/audit-opus.md` (H3–H8, M17–M20, acp LOWs), `/home/thragg/cache/audit-fix-orch-prompt.md` §0/§2, `research/notes/audit-v3-fix-service.md` (H3 payload API, `CancelHook`, `run_concurrent`), `research/notes/core-acp.md` |
| Branch / worktree | `fix/acp` @ `/home/thragg/nsh/scode-wt-fix-acp` (cut from `master` `b33cab9`, i.e. `daaa30d` + `fix/service`); commits listed below |

Verified = read/run on this box: Linux 6.12, rustix 1.1.6, scode-service as merged by fix-service (`run_concurrent`, `CancelHook::track`, payload JSON). Assumed = agent behaviour taken from the audit (Codex/Gemini shapes, Codex usage updates while waiting) and exercised through the mock agent, not a live agent.

Owned and touched: `services/scode-acp/**` only (`src/`, `src/bin/acp-mock-agent.rs`, `tests/`, `benches/`); nothing under `docs/`, `specs/`, `references/`, no UI files; `#![forbid(unsafe_code)]` and `#![deny(missing_docs)]` untouched.

Commands: `bash ~/cache/fix-acp-cargo.sh <args>` = the §2 guard (free ≥ 3 GiB, `flock -o $TMPDIR/cargo-slot-1.lock`, `CARGO_BUILD_JOBS=2`, `CARGO_TARGET_DIR=$HOME/cache/fix-acp-target`, `CARGO_PROFILE_DEV_DEBUG=0`, `TMPDIR=$HOME/cache/tmp`).

**Final gate (HEAD `e58a932`):** `cargo fmt --check` clean · `cargo clippy --all-targets -- -D warnings` clean (the only warning on the box is scode-service's unused `AtomicU8` import, a dependency, follow-up 3) · `cargo test --no-fail-fast`: **103 passed, 0 failed, 1 ignored** (the pre-existing 60 s idle variant). No mock agent, deaf agent or `scode-acp` process survived any run of the final gate.

Commits on `fix/acp` (one per HIGH; the MEDIUM/LOW fixes share one commit because the build slot was shared with two other agents and only HEAD was built):

| commit | content |
|---|---|
| `b8ced96` | H8 — the permission screen (all targets, kernel-like resolution, no targetless/command auto-allow) |
| `a1e05cf` | H4 + M18 — `session/load` without `sessionId`, load-time updates dropped |
| `281446a` | H7 — traffic while a permission request is open |
| `364520f` | H6 — `run_concurrent`, non-blocking ops, cancel hook, streaming `events` |
| `e58a932` | acp side of H3, M17, M19, M20, acp LOWs |

## Protocol change (H6) — what a host must know

| op | before | after |
|---|---|---|
| `prompt` | blocked until the turn's first interruption or its end (serial loop) | returns at once: `{ status: "running", turn, events, dropped, next? }` |
| `events { cursor? }` | `{ turn, events, next?, dropped }` | a turn reply: `{ status, turn, events, dropped, next?, request?, reason?, stopReason?, usage?, error? }`; without `cursor`: the events after the last auto-delivered one; `cursor: 0`: from the start of the turn |
| `permission` / `answer` | blocked until the next interruption or the end | queue the decision and return at once (the reply may still show the request; `events` reflects the applied state) |
| `cancel` | service op replying `{ status, turn, events, next?, ms }` | answered by `child::run_concurrent` with `{ cancelled }`; the host cancels with `ServiceHandle::bump_gen()` (writes `cancel { gen }`), which fires the turn's canceller; `events` (now under the new generation) reports `cancelled`. An explicit `request(Op::Cancel, { gen })` at the current generation cancels that generation for good — the host must `bump_gen` before its next request |
| error turn | `prompt`/`permission`/`answer` returned `Err(ScodeError)` | the reply is `Ok` with `status: "error"` and `error: { code, message, detail }`; `prompt` returns `Err` only for synchronous refusals (`E_PARSE`, `E_CONFLICT "a turn is already running"`) |
| threads | 2 while a panel is open with no turn | 3: loop, the loop's worker (blocked on its channel), the parked turn worker |

A turn now runs until the agent answers, the host cancels or the panel closes; no request deadline bounds it (none is needed: no request blocks on it).

## Findings and fixes

| id | file:line (after) | fix | test | red → green |
|---|---|---|---|---|
| **H8** (1) targetless `read` allowed | `src/permission.rs:281-337` (`decide`), `src/wire.rs` `PermissionRequest::targets` | no target → `Ask`, even read-only, even under `autoApprove` | `tests/audit_v3.rs` `h8_1_a_read_without_a_target_asks_instead_of_being_allowed` | red: `read with no target was auto-allowed ("allow")` → green |
| **H8** (2) targetless edit auto-approved | same | as above | `h8_2_a_targetless_edit_is_not_auto_approved` | red: `an edit with empty locations was auto-approved under autoApprove ("allow")` → green |
| **H8** (3) only the first location checked | `src/wire.rs` `targets()` (every `locations[].path`, `toolCall.path`, legacy `path`, once), `permission.rs` `decide` loops over all | any target outside → `Deny` | `h8_3_every_location_must_be_inside_the_workspace` | red: `read (autoApprove true) with [inside, outside] was allowed` → green |
| **H8** (4) symlinks never resolved | `permission.rs:174` `lexical_join` (keeps `..`), `:190` `resolve` (kernel-like walk: existing components canonicalised, `..` folded after symlinks, missing tail lexical; dangling link / loop → unresolvable → `Deny`) | targets resolved against the canonical roots | `h8_4_a_symlink_to_outside_is_outside`, `h8_service_asks_before_editing_through_a_symlink_even_under_auto_approve`, lib `resolve_follows_symlinks_folds_dotdot_after_them_and_keeps_the_missing_tail` | red: `read of link.txt (autoApprove false) through a symlink left the workspace` and at the service `a write through a symlink to … was auto-approved: status done, decision allow` (the outside file was written) → green: `deny`, outside file untouched, host never asked |
| **H8** rawInput command | `permission.rs:200` `holds_command` (key `command`/`cmd` at any depth), `evaluate` (kind `execute` too) | never auto-allowed | `h8_5_a_raw_input_command_is_never_auto_approved`, lib `a_command_in_the_raw_input_or_an_execute_is_never_auto_approved` | red: `"edit" with rawInput {"command":"rm -rf ../x",…} was auto-approved under autoApprove ("allow")` → green |
| **H4** second turn fails | `src/wire.rs:430` `Loaded` (all fields optional), `src/turn.rs` `on_session`/`parse_session`/`retry_without_load` (`load_fallback()` keeps the reason) | requested id kept when `sessionId` is absent; refused *or malformed* load retried once as `session/new` | `h4_m18_the_second_turn_resumes_when_the_agent_omits_the_session_id_and_replays_no_history`, `h4_a_load_result_without_a_session_id_keeps_the_requested_id`, `h4_a_refused_or_malformed_load_falls_back_to_session_new_once`, `h4_the_fallback_reason_is_kept` | red: driver `Parse("session result: missing field `sessionId`")`, service `unexpected error … "session result: missing field `sessionId`"`, malformed load `Parse("session result: invalid type: integer `5`…")` → green |
| **M18** load-time updates emitted | `src/turn.rs` `on_frame` OpeningSession arm → `absorb` (only `available_commands_update` is recorded, nothing emitted) | discarded | `m18_updates_sent_while_the_session_opens_are_not_emitted` (+ the `h4_m18` service test: turn 2 texts are exactly `Hello `, `from `, `mock`) | red: `history replayed by session/load was emitted as new` → green |
| **H7** frame while a request is open is fatal | `src/turn.rs` `on_prompting` (updates applied; the prompt reply under an open request stays a violation), `ask`/`open`/`answered` (queue), `src/wire.rs` `Incoming::UnknownRequest`/`UnknownNotification`, `method_not_found_line`; `src/catalog.rs` answers unknown requests too | updates applied, further requests queued, unknown requests answered `-32601`, unknown notifications ignored; non-JSON lines and broken envelopes stay violations | `h7_1_updates_while_a_permission_request_is_open_are_applied_not_fatal`, `h7_2_a_second_request_while_one_is_open_is_queued_not_fatal`, `h7_3_unknown_requests_are_answered_with_32601_and_unknown_notifications_ignored`, `h7_service_a_usage_update_during_a_pending_permission_request_does_not_end_the_turn` | red: `Parse("agent request while another is open")` (×2), `"unknown ACP method fs/read_text_file"`, service `E_PARSE "no such permission request is open"` (the turn had died under the pending request) → green: usage `[999, 120]` delivered, mock log `unknown-answered:"u1"` |
| **H6** serial loop, blocking prompt | `src/main.rs` (`run_concurrent`), `src/service.rs` rewritten (`prompt` returns at once, `snapshot`, `cancel_turn` via `CancelHook::track`, `stop_session`/`shutdown` without the shared lock, catalog probes tracked for EOF, `REPLY_BUDGET` 1 MiB, `page`/`event_size` without clones) | see §Protocol change | `h6_prompt_returns_at_once_and_events_stream_while_the_turn_runs`, `h6_a_hanging_agent_is_cancelled_without_a_request_deadline`, `h6_permission_and_answer_return_at_once` | red: `prompt blocked for 1.8 s` (status `done` instead of `running`), `prompt must return at once, not block until the deadline: E_TIMEOUT: deadline` (the 3 s host deadline killed the service) → green: `running` in < 1.5 s, ≥ 4 events read while the agent is alive, `bump_gen` → agent dead < 2.5 s, `events` `cancelled`, state `Active`, next turn `done` |
| **H3** acp side | `src/service.rs:58` `REPLY_BUDGET` (1 MiB, payload), `src/turn.rs:62-70` `MAX_ERROR_TAIL` 2 KiB / `MAX_AGENT_ERROR` 1 KiB (`redacted_error`, `with_tail`), usage and `available_commands_update` bounded through `bound_data` (`on_update`), title cut to `MAX_EVENT_TEXT` (`to_json`), `src/catalog.rs` `decorate` | fatal paths closed by fix-service (payload JSON, capped error replies); the service now bounds what it puts in a reply | `h3_acp_a_70_kib_prompt_a_long_title_usage_and_reason_all_arrive_bounded`, `h3_acp_a_stderr_line_over_64_kib_does_not_lose_the_error` | not a fatality on this base: the 70 KiB prompt was accepted and the `E_PARSE` arrived as a reply (pre-fix run). Red for the stated hygiene: `the agent's title is capped, not forwarded whole` (70 KiB) and `the service bounds the tail itself: 102442 bytes` → green: replies 33 693 / 33 122 bytes, message 2 093 bytes ending with `)` |
| **M17** close hangs on a stuck write | `src/service.rs` `stop_session` (SIGINT → `KILL_GRACE` → `SIGKILL` → `SETTLE` → the worker is detached, never joined unbounded → final `SIGKILL`), `src/turn.rs` `AgentProcess::write_checked` (`poll` in `TICK` slices, ≤ `PIPE_CHUNK` per write, re-checks the cancel flag, `STDIN_STALL` 15 s) | kill first, bounded wait | `m17_close_ends_a_turn_stuck_writing_to_a_deaf_agent` (`tests/deaf_agent.sh`: answers `initialize`/`session/new`, ignores SIGINT, never reads stdin; 200 KiB prompt fills the pipe) | red (post-H6): `close must not hang on a worker stuck writing to an agent that ignores SIGINT: E_TIMEOUT: deadline` (6 s) → green: close in ≈ 2.1 s, no `sleep 1000.7319` survivor, panel reusable |
| **M19** `plan` dropped | `src/wire.rs` `SessionUpdate::Plan`, `src/turn.rs` `on_update` | emitted as a `plan` event (payload verbatim) | `m19_the_standard_plan_update_is_emitted` | red: `a plan event` (none) → green |
| **M20** prompt hides the target | `src/turn.rs` `Interrupt::to_json` (`targets`, `rawInput` bounded by `bound_data`, `diff` via `diff_of`: `oldText`/`newText` and friends, or `patch`), `tool_json` adds `locations` | every target, the raw input and a bounded diff | `m20_the_approval_prompt_carries_every_target_the_raw_input_and_a_bounded_diff` | red: `every target, once — left: Null` → green |
| LOW numeric request ids | `src/service.rs` `request_id_param` (string or number) | | `low_numeric_request_ids_can_be_answered` | red: `E_PARSE "requestId must be a string"` → green (`permission { requestId: 7 }`) |
| LOW cancelled first turn loses its session | `src/service.rs` `worker_main` (any session the agent confirmed is kept, every outcome) | | `low_a_cancelled_first_turn_keeps_its_session` | red: mock log `… "session/new" …` instead of `"session/load"` for turn 2 → green |
| LOW `locations: null` ends the turn | `src/wire.rs` `null_default` on `ToolCallUpdate::locations` and `PermissionRequest::options` | `null` = none | `low_null_locations_and_options_do_not_end_the_turn` | red: `"invalid ACP session/update: invalid type: null, expected a sequence"` → green |
| LOW large event copies | `src/service.rs` `snapshot`/`page` (no `TurnState` clone, no `Event` clone; `event_size` measures without serialising) | | by construction (no runtime test: a `Clone` counter is not available to integration tests) | inspection: `events()` cloned the whole state (≤ 2 000 events) per call, `page()` cloned each event and serialised `data` twice |

Also landed: mock modes `--target P`, `--chatty`, `--drip N`, `--bigtitle`, `--bigusage`, `--noisy-stderr`, `--numeric`, `--mute`; the mock answers `session/load` like Codex/Gemini (no `sessionId`, one replayed chunk); `tests/common/mod.rs` gained `turn_events`/`follow`/`settled`/`settled_after`/`prompt_settled`/`kill_survivors`; every test guard kills surviving fixtures (process groups) on every path, panics included, and the guard script uses `flock -o` so a fixture can never inherit the build-slot fd.

## Not reproduced / disproved

| finding | proof | code changed? |
|---|---|---|
| H3 acp side, *fatality* ("a long permission title … a stderr line over 64 KiB takes the error path") | on this base (`fix/service` merged) the pre-fix code already delivered the replies: `h3_acp_a_70_kib_prompt…` first failed only on `status: done vs running` (the 70 KiB prompt was accepted and the turn completed), `h3_acp_a_stderr_line…` first failed on `unexpected error WireError { code: Parse, message: "ACP frame must be a JSON object" }` reaching `ok()` — i.e. the `E_PARSE` reply arrived and the service stayed up. The *caps* were missing and were fixed red-first (title 70 KiB, message 102 442 bytes). | yes (caps) |
| M17, "nothing stops the agent if the service is SIGKILLed" | reproduced for an agent that ignores stdin EOF: a `catalog` probe of `sleep 30.4242` with a 500 ms host deadline → the service was killed, `the probe's agent died with the service — left: 1`. Neither `Launch` nor `Supervisor` offers a way to register an extra process group (read: `crates/scode-service/src/supervisor.rs:143-200`, `:284-297`), and `PR_SET_PDEATHSIG` needs `pre_exec` (unsafe). The test now uses the mock (`--mute`, exits on stdin EOF), which is the documented contract (every ACP CLI exits on stdin EOF). | no (follow-up 2) |
| H7, "non-JSON lines are fatal" | kept fatal on purpose: a line that is not JSON-RPC means the stream is not ACP; `tests/service_suite.rs malformed_agent_output_is_a_parse_error_and_the_turn_errors` and `review_acp.rs f01` pin it. The brief's fix list names updates, queued requests, `-32601` and unknown notifications only. | no |

## Counts

| test binary | passed | ignored |
|---|---|---|
| lib unit tests (incl. 3 new: `no_target_is_never_auto_allowed`, `a_command_in_the_raw_input_or_an_execute_is_never_auto_approved`, `resolve_follows_symlinks_folds_dotdot_after_them_and_keeps_the_missing_tail`) | 12 | 0 |
| `tests/acp_wire.rs` | 12 | 0 |
| `tests/audit_v3.rs` (new: 6 H8, 5 H4/M18, 4 H7, 3 H6, 2 H3, 1 M17, 1 M19, 1 M20, 3 LOWs) | 26 | 0 |
| `tests/lifecycle.rs` | 5 | 1 |
| `tests/permission.rs` | 11 | 0 |
| `tests/review_acp.rs` | 14 | 0 |
| `tests/service_suite.rs` | 18 | 0 |
| `tests/turn_direct.rs` | 5 | 0 |
| **total** | **103** | **1** |

Baseline on `b33cab9` before this pass: 74 passed, 1 ignored.

Measured on the final tree (`--nocapture`): the `awaiting_permission` reply for a 70 KiB title is 33 693 bytes (title cut to 16 KiB + `…`), the `done` reply for a 70 KiB usage update 33 122 bytes, the `E_PARSE` message for a 100 KiB stderr line 2 093 bytes (was 102 442); `close` against the deaf agent (200 KiB prompt stuck in the pipe, SIGINT ignored) returns in 2.00 s.

## Follow-ups (outside this crate, or needing a decision)

1. **Docs/spec (not editable here).** `docs/ARCHITECTURE-EXTENSIONS.md` §6.3 / `research/notes/core-acp.md` describe the serial loop, blocking `prompt`, the service-owned `cancel` reply and 2 idle threads: §Protocol change above is the new contract. `specs/tla/AcpApproval.tla` models `RequestPermission` only while `permission = "absent"`; H7 allows updates and queued requests while one is open, and H8 adds "no target → Ask" — re-run TLC after the spec owner updates it. `specs/tla/ServiceLifecycle.tla` models `cancel` as a request answered by the service.
2. **Agent process group under a SIGKILLed service (M17, second half).** Options: a tiny setuid-free helper crate doing `pre_exec` + `PR_SET_PDEATHSIG` (unsafe, so outside `forbid(unsafe_code)` crates), or a `Launch`/`Supervisor` API to register an extra process group for `killpg` on close/fault (scode-service, fix-service's file). Today's mitigations: stdin EOF (every ACP CLI), the explicit group kill on every service path, the kill-first bounded `close`.
3. **`crates/scode-service/src/supervisor.rs:31`** — `use std::sync::atomic::AtomicU8;` is unused (the only warning in `cargo clippy --all-targets -- -D warnings` for the acp workspace; dependencies do not fail the build). fix-service's file.
4. **Host wiring.** `scode-app` must follow turns with `events` (no blocking `prompt`), cancel with `ServiceHandle::bump_gen()`, and read error turns from `error` in the `events` reply. No host code uses the panel yet.
5. **Other newer `sessionUpdate` kinds** (`plan_removed`, `notice`, `session_info_update`, `config_option_update`, `terminal_*`, `compaction_*` in agent-client-protocol ≥ 5) still land in `Other` and are dropped; M19 asked for `plan` only.
6. **Build-slot contention (process).** Slots 1 was shared by three agents (vim, img-archive, acp) and vim's `--release` budget/proptest runs held it for 20–30 min at a time; ~2 h of this pass were spent queued. Test fixtures must never inherit the lock fd (`flock -o`) — fixed here for this agent.
