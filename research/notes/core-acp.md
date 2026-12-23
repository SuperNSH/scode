# core-acp — `services/scode-acp` (WS5b, C3 ACP agents panel service, id `acp`)

| | |
|---|---|
| Status | done (residuals in §Residuals) |
| Owner | subagent `acp` (pi `zai/glm-5.4`, terminal `t1d7` orchestrator) |
| Last updated | 2026-12-23 |
| Depends on | `docs/ARCHITECTURE-EXTENSIONS.md` §1, §2 row C3, §3, §5.2, §6 (§6.2, §6.3), §9 rows 57 and 71; `docs/prd/110-security.md`, `070-extensions.md`, `120-testing-and-tla.md`; `research/notes/core-service.md`; `crates/scode-workspace/src/trust.rs`; `research/notes/ext-survey/lane.md` rows C1–C6, C22; `/home/thragg/cache/scode-brief-acp.md` |
| Branch / worktree | `core/acp` @ `/home/thragg/nsh/scode-wt-acp` (cut from `master` `98b3ead`) |

Verified = read/run on this box; assumed = not measured. Numbers come from the commands below with
`CARGO_TARGET_DIR=$HOME/cache/acp-target`, `CARGO_BUILD_JOBS=2`, `CARGO_PROFILE_DEV_DEBUG=0`,
`TMPDIR=$HOME/cache/tmp`, `bash ~/cache/scode-build-guard.sh` before every cargo invocation. The root
`Cargo.lock` is untouched (`git status` shows only `services/scode-acp/`, `specs/tla/Acp*`,
`specs/tla/README.md`, `THIRD_PARTY_NOTICES.md`, this note).

## What landed (exact paths)

| Path | Content |
|---|---|
| `services/scode-acp/Cargo.toml`, `Cargo.lock` | separate workspace (`members = ["."]`), `[profile.release] opt-level = 3, lto = "thin"`; deps `scode-service` (path, `default-features = false, features = ["host"]` — **no `sandbox` feature**), `scode-proto` (path), `serde`, `serde_json`, `regex = "=1.13.2"` (only `pattern` validation of elicitation answers), `rustix = "=1.1.6"` (`process`, `event`, `time`, `std`: `poll`, `kill_process_group`, `pidfd_open` — safe APIs only); dev `divan`, `tempfile`, `rustix`; lints `unsafe_code = "forbid"`, `missing_docs = "deny"`; feature `mock` (default on) gates the mock binary |
| `services/scode-acp/.gitignore` | `target/` |
| `src/lib.rs` | `#![forbid(unsafe_code)] #![deny(missing_docs)]`; modules `wire`, `permission`, `turn`, `catalog`, `receipts`, `service` |
| `src/wire.rs` | ACP v1 JSON-RPC 2.0 over stdio, adapted from Lane `acp_wire.rs`: strict `Incoming::parse` (`jsonrpc` must be `"2.0"`, unknown method / missing id / result+error → `Err`), typed `SessionUpdate` (`non_exhaustive` → `Other`), `ToolCallUpdate`, `PermissionRequest` (official `toolCall` + legacy `toolName`/`path`), `ElicitRequest`, `InitializeResult`/`AgentCapabilities` (`loadSession` **or** `sessionCapabilities.load`), outgoing `ClientRequest` (`initialize`, `session/new`, `session/load`, `session/prompt`), `redact_secrets`, `ThinkStreamFilter` |
| `src/permission.rs` | the screen (`evaluate` → `Allow`/`Deny`/`Ask`): read-only tool names / `toolCall.kind` auto-allowed inside the roots; absolute, `..`, drive-letter, `\\`, `~` targets resolved lexically against the canonical root and denied when outside; protected-home scans (`find ~`, `rg … ~/Documents`, `ls $HOME`, …) denied; everything else asks, or auto-allows under `autoApprove`; `verdict_of` (option id / kind → allow or deny); typed elicitation (`question_from_schema`, `validate_answer`) |
| `src/turn.rs` | `AgentProcess` (`process_group(0)`, `env_clear` + base env + `agent.env`, pipes, `interrupt`/`kill` to the pgid, `terminate` = SIGINT → `pidfd` wait ≤ 2 s → SIGKILL → wait), `LineReader` (poll + read with a deadline and a wake socket, 1 MiB line cap), `spawn_stderr_drainer` (bounded redacted tail, exits on `stop`/EOF), `TurnDriver` (pure state machine: `Initializing → OpeningSession → Prompting → Finished`, `session/load` of the previous id only when advertised, permission/elicitation handling, events), `run_turn` (spawn, drive, kill on every path) |
| `src/catalog.rs` | `probe`: spawn → `initialize` → `session/new` → `configOptions`/legacy `models`/`agents`/commands → kill; 10 s deadline; no cache, no prewarm |
| `src/receipts.rs` | `ConsentReceipt { workspace, command, args, at_ms }` ring of ≤ 64 |
| `src/service.rs` | `AcpService` (`Dispatch`, cloneable): `open` (trust gate + receipt + worker thread), `catalog`, `prompt`, `permission`, `answer`, `events`, `cancel`, `status`, `close`; event log with sequence numbers, ≤ 200 events / 56 KiB per reply, ≤ 16 KiB text, ≤ 2 000 per turn |
| `src/main.rs` | `scode-acp`: `child::run(service.clone())` then `service.shutdown()` (kill the agent pgid with `SIGKILL`, no grace) — **no sandbox is applied** (recorded decision, below) |
| `src/bin/acp-mock-agent.rs` | the mock ACP CLI (`acp-mock-agent`, `required-features = ["mock"]`): advertises `loadSession` + `sessionCapabilities.load`; modes `--evil`, `--ask`, `--form`, `--hang`, `--malformed`, `--crash`, `--slow N`, `--flood N`; pid → `$ACP_MOCK_PIDFILE`, methods → `$ACP_MOCK_LOG`; keeps reading stdin until EOF like a real CLI |
| `tests/common/mod.rs` | supervisor helpers (real binary, `Launch.env` = `PATH`/`HOME`/`TMPDIR`), per-test mock symlink `acp-mock-agent-<scratch>` so `pgrep -f` is exact under parallel tests, `/proc` readers |
| `tests/acp_wire.rs` | 12 tests: three hand-written official-schema examples round-trip, strict envelope, unknown method, legacy permission params, `<think>` splitter, redaction |
| `tests/permission.rs` | 11 tests on the screen and on `TurnDriver` (ask with the agent's option ids, deny outside, auto-approve only short-circuits the ask, approval forms, typed validation) |
| `tests/turn_direct.rs` | 4 tests: `run_turn` and `catalog::probe` without a socket |
| `tests/service_suite.rs` | 17 tests through the real `Supervisor` + real binary |
| `tests/lifecycle.rs` | 4 tests + 1 `#[ignore]`d 60 s variant |
| `benches/acp_bench.rs` | divan `wire_parse_session_update_1k`, `wire_parse_permission`, `permission_evaluate`, `turn_mock_roundtrip`, `catalog_probe_mock`, `driver_on_update_1k` |
| `specs/tla/AcpApproval.tla` + `.cfg`, `specs/tla/AcpCatalog.tla` + `.cfg` | adapted from Lane `Approval.tla` / `Catalog.tla`; TLC green, mutation-checked |
| `specs/tla/README.md` | two spec rows, the 2026-12-23 run line, traceability rows |
| `THIRD_PARTY_NOTICES.md` | 7 rows for Lane (framing, permission core, elicitation forms, `redact_secrets`/`ThinkStreamFilter`, lifecycle, catalog probe, TLA+ models), Apache-2.0 |

Size (`wc -l`): `src/` 3 833 Rust (lib 3 533 + mock 279 + main 21), tests 1 966, bench 152, specs 183.

### Wire shapes (as implemented)

| op | params | result |
|---|---|---|
| `open` | `{ root, trusted, autoApprove?: false, agent: { command, args?: [], env?: {} } }` | `{ receipt: { workspace, command, args, atMs } }` |
| `catalog` (`{"custom":"catalog"}`) | `{ agent: { command, args?, env? }, root? }` | `{ name?, protocolVersion, agentCapabilities, configOptions, models, agents?, commands?, ms }` |
| `prompt` (`{"custom":"prompt"}`) | `{ text }` | `{ status, turn, events, dropped, next?, request?, reason?, stopReason?, usage? }` |
| `permission` (`{"custom":"permission"}`) | `{ turn, requestId, optionId }` | same shape as `prompt` (events continue after the ones already delivered) |
| `answer` (`{"custom":"answer"}`) | `{ turn, requestId, value }` (`value` = answer object, or `"accept"`/`"decline"`/`"cancel"`) | same shape as `prompt` |
| `events` (`{"custom":"events"}`) | `{ cursor? }` | `{ turn, events, next?, dropped }` |
| `cancel` | `{ gen? }` (ignored: one turn at a time) | `{ status, turn, events, next?, ms }` |
| `status` | `{}` | `{ open, root, agent: { command, args, autoApprove }, turns, receipts, agentsAlive, threads }` |
| `close` | `{}` | `{ ok: true }` |

`status` ∈ `awaiting_permission | awaiting_input | done | cancelled | error`. Event kinds:
`agent_message` (thought chunks carry `data.thought: true`), `tool_call`, `tool_call_update`, `plan`,
`usage`, `question`, `permission` (`data.decision` ∈ `allow | deny | ask`). Errors: unknown op / bad
params / protocol violation → `E_PARSE`; agent exit ≠ 0 (or 0 before the prompt reply), host cancel,
deadline → `E_CANCELLED` (`"agent exited <code>"`, `"turn cancelled"`, `"agent handshake deadline"`),
spawn failure → `E_IO`, untrusted open → `E_PERMISSION "workspace not trusted"`, `prompt` while a turn
runs → `E_CONFLICT`.

### Design facts worth knowing

- **0 warm agents, proven.** Every `prompt` spawns the CLI, runs `initialize` → `session/new` (or
  `session/load` of the previous id when `agentCapabilities.loadSession` or `sessionCapabilities.load`
  is advertised) → `session/prompt`, and `terminate`s the process group when the agent answers, violates
  the protocol, exits, is cancelled or the service is closed/gets EOF. `service_suite::clean_turn…`
  reads the mock's pid from its pidfile and asserts `/proc/<pid>` is gone *in the same reply*; every
  suite test holds an `Agents` guard that fails on drop if a `pgrep -f acp-mock-agent-<scratch>` survivor
  exists; `lifecycle::idle_open_5_s…` asserts 0 agents while a panel is open with no turn. The mock
  only exits on stdin EOF *or* a signal, and the service never closes stdin before `terminate`, so a
  dead mock at reply time means the signal landed.
- **Kill path.** `SIGINT` to the pgid (== the agent's pid, `process_group(0)`), then a `pidfd` poll for
  the 2 s grace (`KILL_GRACE`), then `SIGKILL` to the pgid and `wait`. `cancel` and `close` send the
  `SIGINT` from the service loop (the worker is blocked in `poll` on the agent's stdout and wakes on
  EOF); `shutdown` (socket EOF) sends `SIGKILL` immediately so the process exits within the 250 ms
  budget.
- **Concurrency.** `crates/scode-service/src/child.rs` on this branch exposes only `child::run` /
  `run_on` (no `run_concurrent`), so **`child::run` was used** and every op runs on the loop thread.
  The turn itself runs on the **one worker thread spawned at `open`** and joined at `close`; it parks on
  a channel (0 CPU, 0 voluntary context switches while idle — measured) and reads the agent's stdout
  through `poll` with a second fd, a wake socket the loop writes to after queueing a `permission` /
  `answer` decision. `prompt` / `permission` / `answer` park on a condvar and re-check, every 50 ms
  (`PEER_TICK`), whether the host closed the socket (a dup of fd 1 polls `RDHUP|HUP`): on EOF they
  cancel the turn, `SIGKILL` the agent and answer, so the loop reaches `recv() == EOF` and exits 0
  instead of being killed after the supervisor's 250 ms grace (`lifecycle::eof_during_a_turn…`).
  Because the loop is synchronous, a `cancel` cannot overtake a pending `prompt`; it is processed
  between requests (an `awaiting_*` turn is the mid-turn case the suite covers) and the per-request
  deadline of the host is the bound for a turn that never interrupts (`hang…` test). When
  `child::run_concurrent` lands, `cancel` already sets the flag, interrupts the pgid and wakes the
  waiter.
- **Trust gate.** `open` refuses with `E_PERMISSION "workspace not trusted"` unless `params.trusted ==
  true`; `root` must be absolute, without a `..` segment, an existing directory (canonicalised); the
  `agent.command` a non-empty string, `args` an array of strings, `env` an object of strings,
  `autoApprove` a boolean. Every accepted `open` pushes a `ConsentReceipt { workspace, command, args,
  at_ms }` (≤ 64, oldest dropped), returned in `open`, listed by `status`, cleared by `close`. The
  host decides trust (`scode_workspace::trust::TrustStore`); the service never second-guesses it, it
  only refuses without the explicit flag.
- **Permission screen.** `permission::evaluate(tool_name, tool_kind, target, auto_approve, roots)`:
  protected-home scan → `Deny`; target present → resolved lexically against the canonical root
  (`file://` stripped, `.`/`..` folded; drive letter, leading `\\`, `~` unresolvable) → outside →
  `Deny` (even read-only, even `autoApprove`); inside → read-only (`READ_ONLY_FS_TOOLS` names after
  `mcp__server__`/`/`/`:`/`.` stripping, or `toolCall.kind ∈ {read, search, think}`) → `Allow`, else
  ask-or-auto-allow; no target → read-only `Allow`, else ask-or-auto-allow. `Deny` answers the agent
  with its `reject_*` option id when it offered one, else `outcome.cancelled`; `Allow` picks
  `allow_once` → `allow_always` → first option; `Ask` interrupts with the agent's own
  `{ optionId, name, kind }` list (legacy agents that sent no `options` get synthesised
  `allow_once`/`reject_once` ids and the legacy `{ outcome }` reply shape). `permission { optionId }`
  must name one of those ids (`E_PARSE` otherwise).
- **Elicitation.** `elicitation/create` with `mode: "form"` (or absent) → typed `Question` from
  `requestedSchema` (`string` → text / choice via `oneOf`/`enum`, `number`, `integer`, `boolean`,
  `array` → multiple) → `awaiting_input`; `answer` validates the object (`minLength`/`maxLength`/
  `pattern`/`minimum`/`maximum`/`minItems`/`maxItems`/`required`/unknown fields/duplicates) on the
  loop thread and fails with `E_PARSE` before the agent sees anything; `"decline"`/`"cancel"` are
  passed through. Any other `mode` (Codex-style approval form) is auto-`accept`ed **only** under
  `autoApprove`, otherwise `awaiting_input` with `approval: true` answered by `"accept"`/`"decline"`/
  `"cancel"`. Unsupported schemas are declined without asking.
- **Events.** One event per `session/update` (chunks stay chunks), text ≤ 16 KiB (UTF-8 boundary,
  `…`), secrets redacted (`sk-`, `AIza`, `fal_`, `fal-`, `ghp_`, `xoxb-`, ≥ 12 chars) before the event
  is stored; the log is per turn, ≤ 2 000 events (oldest dropped, `dropped` counts), sequence numbers
  monotonic across the panel; a reply carries ≤ 200 events and ≤ 56 KiB (`REPLY_BUDGET`, under the
  64 KiB frame header) and advances a per-turn `delivered` cursor; `next` is the cursor for
  `events { cursor }` (which never moves the cursor). `--flood 450` pages 454 events in 3 replies.
- **Agent protocol violations** (non-2.0 envelope, unknown method, malformed JSON, line > 1 MiB,
  reply out of order, two requests at once, JSON-RPC error on `initialize`/`session/new`/`session/prompt`)
  end the turn with `E_PARSE` (the agent's message and the redacted stderr tail in `detail`-like
  suffix), the process group is killed and the next `prompt` spawns fresh. `session/load` failing
  falls back to one `session/new` before failing.
- **Agent environment.** `env_clear()`, then the service's `PATH`, `HOME`, `TMPDIR`, `LANG`, `USER`
  (whatever the host passed in `Launch.env` — the supervisor clears the environment), then
  `agent.env` from `open`. The agent inherits the service's fds it does not close: the host socket dup
  created by `child::run` has no `CLOEXEC` (observed as fd 4 in the mock's `/proc/<pid>/fd`) — a
  host-crate detail, see residuals.

## No self-sandbox — recorded decision

`scode-acp` **never calls `LinuxSandbox`** and does not depend on the `sandbox` feature. The viewer
sandbox (`docs/ARCHITECTURE-EXTENSIONS.md` §6.3: Landlock ruleset, seccomp denying `socket`/`connect`/
`execve`/`fork`, no readable path) is applied before byte 0 and inherited across `exec`, so it cannot
be combined with execing a user-chosen agent CLI: Claude Code / Codex / Gemini / opencode need the
network, the home directory (credentials, config) and the workspace, and the service's whole job is
`execve`. Containment is: the host supervisor's own process group, per-request deadline and sticky
quarantine (the suite shows the `--hang` + 500 ms deadline path killing the service and the mock
leaving no survivor); the agent in **its own** process group, killed at turn end / cancel / close /
EOF; the trust gate and consent receipts; the permission screen; redaction. The residual exposure is
stated in the security review below.

## Adaptation list (Lane `ext/core/src`, Apache-2.0, HEAD `2f04c59`)

Kept (code, headers/markers preserved, notice rows added):

1. `acp_wire.rs` (481 L): `Id`, `Incoming::parse` (made strict: `jsonrpc` must be present and
   `"2.0"`, unknown methods are violations instead of a silent `Extension`), `Request` →
   `ClientRequest` (+ `session/load`, `rename_all_fields = "camelCase"`), `PermissionParams::outcome` →
   `PermissionRequest::selected` / `cancelled`, `SessionChange` → `SessionUpdate` (+ `plan_update`,
   `Other` kept verbatim), `Initialized` → `InitializeResult` (+ `agentCapabilities`).
2. `acp_process.rs`: `READ_ONLY_FS_TOOLS`, `bare_mcp_tool_name`, `is_read_only_tool`,
   `is_absolute_or_unsafe_rel`, `is_under_allowed_read_root` (lexical, no `fs::canonicalize`),
   `is_protected_home_scan`, `evaluate_permission_with_roots` → `permission::evaluate`;
   `process_group(0)`, pgid `SIGINT`→`SIGKILL`, stderr drainer with redaction, `cancel_turn` waking
   the waiters → `AgentProcess`, `spawn_stderr_drainer`, `TurnFlags`, `run_turn`.
3. `acp_questions.rs` (255 L): `QuestionFieldKind`/`QuestionField`/`QuestionChoice`, `field`,
   `choices`, `valid`, `respond` → `permission::{Field, FieldKind, Choice, Question,
   question_from_schema, validate_answer}`; `ask`'s auto-accept of approval forms under auto-approve →
   `TurnDriver::on_question`.
4. `acp.rs`: `HandshakePhase` + `run_acp_protocol` → `TurnDriver` (no model/effort selection);
   `redact_secrets`, `ThinkStreamFilter` (`<think>` splitting; the `pending` buffer is flushed at the
   prompt reply).
5. `acp_catalog.rs`: the probe path (`initialize` → `session/new` → `configOptions`/`models`) →
   `catalog::probe`.
6. `.agents/skills/verify-agent-approval/Approval.tla` → `specs/tla/AcpApproval.tla`;
   `verify-acp-catalog/Catalog.tla` → `specs/tla/AcpCatalog.tla` (both rewritten around this
   service's actions; see TLA+ below).

Stripped: all `nsh_core` / `PropEnum` / `JsObject` / `#[module]` types; the warm-session pool
(6 children, 30 min) — **0 warm agents**; the loopback `tiny_http` MCP server and `lane.json`
discovery; the WebKit/Metal canvas host, snapshot pyramid, frame server, cards (`acp_cards.rs`), the
race board; vendor-protocol adapters C7 (`claude_cli.rs`, `codex_app_server.rs`: 3 080 L — scode uses
the ACP wrappers); the design-project manifest, audit, checkpoints, turn journal, SQLite DB, external
MCP config (`mcpServers: []` is sent); the Codex metadata-warning regex filter and `strip_codex_
metadata_warning`; the IDE-MCP `READ_ONLY_TOOLS` list (`list_projects`, `get_context`, …); the disk
catalog cache / TTL / failure cooldown / in-flight dedupe / prewarm trigger; steering (`_session/
steer`, `session/set_model`, `session/set_config_option`); tokio / event_listener / getrandom
(std threads, a condvar and `poll` instead). `ChatQueue.tla` was read and not ported (it models a
chat-drawer queue the service does not have).

## Commands and counts

```sh
cd services/scode-acp
cargo test --workspace        # 55 passed / 0 failed / 1 ignored (the 60 s idle variant)
#   lib 7 · acp_wire 12 · lifecycle 4 (+1 ignored) · permission 11 · service_suite 17 · turn_direct 4
cargo test --workspace --test lifecycle -- --nocapture --include-ignored   # 5 passed / 0 failed (60.4 s)
cargo clippy --workspace --all-targets -- -D warnings                     # clean
cargo fmt --all -- --check                                                 # clean
cargo bench                                                               # below
cd ../.. && cargo check --workspace                                       # Finished dev profile (root Cargo.lock unchanged)
cd specs/tla && TLA2TOOLS_JAR=/home/thragg/nsh/scode/specs/tla/tla2tools.jar ./run.sh   # 8/8 green
```

Suite coverage of the brief's list (`tests/service_suite.rs`): untrusted `open` → `E_PERMISSION` and
no agent ever spawned (no pidfile, no `ACP_MOCK_LOG`) · bad `open` params → `E_PARSE` (8 shapes) ·
`catalog` < 1 s with the mock's capabilities, `session/new` + `initialize` only in the mock log,
nothing left behind, spawn failure → `E_IO` · clean turn → `done`, 3 `agent_message` + `usage`,
`stopReason: end_turn`, mock pid dead at reply, 2nd turn = `session/load` · `--ask` → `awaiting_
permission` with the agent's ids, wrong id / wrong turn → `E_PARSE`, reject → `done`, no write,
`tool_call_update failed`; allow → `notes.txt` written · `autoApprove` → ask short-circuited, outside
root still `deny` · `--evil` → `deny` without asking · `--form` → `awaiting_input`, wrong type /
missing required / non-object → `E_PARSE`, right type resumes with the answer echoed · `--hang` +
host deadline 500 ms → `E_CANCELLED "deadline"`, service reaped, no agent survivor, sticky quarantine
until `release_quarantine` · `--malformed` → `E_PARSE "…ACP frame…"`, `events` still readable ·
`--crash` → `E_CANCELLED "agent exited 3"` · `cancel` mid-turn (`awaiting_permission`) → `cancelled`
in < 2.5 s, pid gone, late `permission` → `E_PARSE`, a new turn asks again · paging with `next` ·
`close` → agent gone, receipts cleared, reopen works · unknown op / unsupported op / bad params →
`E_PARSE`, service keeps serving · 70 reopens → 64 receipts, `open` alone never spawns.

## TLA+

| Spec | Constants | Result |
|---|---|---|
| `AcpApproval.tla` | none | TLC green — 66 generated / 40 distinct, depth 7 |
| `AcpCatalog.tla` | `Timeout = 3`, `MaxClock = 5` | TLC green — 40 generated / 24 distinct, depth 9 |

Invariants: `TypeOK`, `NoWriteWithoutDecision` (`written ⇒ decision ∈ {auto_allow, allow} ∧
permission = closed`), `OutsideRootNeverAsked` (asked ⇒ target inside), `DecisionAnsweredOnce`
(`answers ≤ 1`; a host decision ⇒ exactly one answer), `CancelledEndsTurn`, action property
`NoWriteAfterCancel` (`[][cancelled ⇒ UNCHANGED vars]_vars`); catalog `TypeOK`,
`NoProbeOutlivesTimeout` (live ⇒ clock < Timeout), `NothingPublishedAfterKill`, `OnlyDonePublishes`.

Mutation check (copies under `$TMPDIR/tla-mut`, tla2tools 2.19, Java 21; originals restored and
`cmp`-identical afterwards):

| Spec | Mutation | TLC result |
|---|---|---|
| `AcpApproval` | `Resume` without `decision ∈ {auto_allow, allow}` | `Error: Invariant NoWriteWithoutDecision is violated.` — 26 states |
| `AcpApproval` | `Ask` allowed for a target outside the root | `Error: Invariant OutsideRootNeverAsked is violated.` — 17 states |
| `AcpApproval` | `Answer` leaves the permission open (ask twice) | `Error: Invariant DecisionAnsweredOnce is violated.` — 46 states |
| `AcpApproval` | `Resume` after cancel (phase guard widened, cancel guard dropped) | `Error: Action property NoWriteAfterCancel is violated.` — 42 states |
| `AcpCatalog` | `Tick` no longer kills at the deadline | `Error: Invariant NoProbeOutlivesTimeout is violated.` — 25 states |
| `AcpCatalog` | `Success` lands in `killed` with the catalog published | `Error: Invariant NothingPublishedAfterKill is violated.` (also hits `OnlyDonePublishes`) — 9 states |
| `AcpCatalog` | `Crash` publishes the catalog | `Error: Invariant NothingPublishedAfterKill is violated.` — 5 states |

`./run.sh` (2026-12-23): AcpApproval 66/40 · AcpCatalog 40/24 · DocSync 363/114 · ExtRpc 848/227 ·
LspSync 13 701/2 461 · SaveWatch 6 564/1 202 · SearchCancel 126/28 · ServiceLifecycle 11 912/2 337 —
8/8 green.

## Measured numbers

| What | Value | Method |
|---|---|---|
| Idle panel, 5 s and 60 s | 0 CPU ticks, 0 voluntary context switches, 0 agents, 2 threads (loop + parked worker) | `/proc/<pid>/stat` utime+stime and `/proc/<pid>/status` `voluntary_ctxt_switches`, baseline 300 ms after `open` (`lifecycle.rs`) |
| 20 × open → prompt → close | service PSS slope **16.5 KiB/cycle** (1 417 → ~2 000 KiB, then flat from cycle 7), host PSS slope **5.0 KiB/cycle** (2 514 → 2 653 KiB, flat from cycle 10); 2 threads after every turn (stderr drainer exits) | `smaps_rollup` `Pss:` of the service before `close` and of the test process after reap; least-squares slope |
| EOF with a parked panel | exit 0 in < 250 ms (`Closed`, not quarantined) | `Supervisor::close` wall time |
| EOF during a turn (`--slow 8000`) | exit 0 in < 500 ms, pending `prompt` gets an error, no agent survivor | same + `pgrep` |
| `cancel` mid-turn | `cancelled` in < 2.5 s, pid gone | `service_suite` |
| `catalog` probe | < 1 s (mock) | `service_suite` |
| Bench (divan, p50 = median) `wire_parse_session_update_1k` | 0.895 ms / 1 000 notifications (≈ 0.9 µs each) | `cargo bench`, 100 samples |
| `wire_parse_permission` | 3.28 µs | same |
| `permission_evaluate` (ask / auto) | 0.61 µs / 0.76 µs | same |
| `turn_mock_roundtrip` (spawn → handshake → 3 chunks → stop → kill) | 1.45 ms fastest, 11.6 ms median under the loaded box (other agents building) | same |
| `catalog_probe_mock` | 1.07 ms median | same |
| `driver_on_update_1k` | 1.24 ms (809 K events/s) | same |

Not measured: CPU of a real agent CLI (out of scope: it is the user's process), memory of a turn with
a chatty agent (bounded by the 2 000-event log and the 16 KiB text cap), Windows/macOS paths (the
service uses `rustix` process-group calls; the brief is Linux-only).

## Security review

**Threat model.** The agent CLI is untrusted *input* on stdout (malformed or hostile JSON-RPC) and a
privileged *process* (it runs with the user's rights by design: the user picked it, the host vouched
for the workspace). The host is trusted (it holds the other end of the socket).

What an agent CLI **can** make the service do: spawn it (only after a trusted `open`, which the host
must have consented to and which leaves a receipt); run one turn per `prompt`; deliver ≤ 2 000 events
per turn of ≤ 16 KiB text (the rest is dropped and counted); open one permission request or one
elicitation at a time (a second concurrent request is a protocol violation that ends the turn); make
the service write one JSON-RPC response per open request (the host's `optionId`, or a validated
answer object); exit (→ `E_CANCELLED "agent exited <code>"`, turn `error`). It **cannot**: make the
service reply `accept` to a form the host did not answer (except approval forms under an explicit
`autoApprove` from the host); make the service echo an `optionId` it did not offer; make the service
ask the host about a target outside the root (that is refused outright); keep a process alive past the
turn (pgid `SIGINT` → `SIGKILL` on every path, including service EOF and `close`); crash the service
(every parse is total, `catch_unwind` in `child::run` is the last resort, lines > 1 MiB are refused,
the frame header cap of 64 KiB is respected by the reply budget); write to any path itself through the
service (the service opens no file; it only `exec`s the agent with `cwd` = the root). Note that the
agent process itself has the user's rights — the screen protects the *consent flow*, not the
filesystem.

Path checks: lexical resolution against the canonical root (`open` canonicalises; `..` folds; a
drive letter, a leading `\\` or `~` is unresolvable → deny; an absolute path is allowed only when it
is inside the root and the tool is read-only). Symlinks inside the root that point outside are **not**
resolved (no filesystem access in the screen): a read-only tool on such a link is auto-allowed. Since
the agent CLI can read those paths anyway, the exposure is a consent question, not a confinement
breach; a future host-side canonicalisation (`scode_workspace::trust::canonical_ish`) can replace
`lexical_join` without changing the API.

Secret redaction: `redact_secrets` runs on every event text, on every JSON-RPC error message from the
agent, on the stderr tail that is appended to `E_PARSE` messages, and on the reason strings; the
prefix list is Lane's (`sk-`, `AIza`, `fal_`, `fal-`, `ghp_`, `xoxb-`, ≥ 12 chars). The user's prompt
is sent to the agent verbatim (never redacted, it is the user's own text and does not leave the
service). Limits: a token with another prefix passes; a secret split across two chunks passes.

Trust gate: `trusted` must be literally `true`; `root` absolute, no `..`, existing directory; a
consent receipt is written before any agent is spawned and `open` alone never spawns; `status` lists
the receipts so the host can show what it consented to; `close` clears them.

Process-group kill: `process_group(0)` makes the pgid equal the agent's pid; `SIGINT` then `SIGKILL`
go to the whole group (grandchildren that did not `setsid` die too); `wait` reaps the direct child.
No `PR_SET_DEATHSIG` (needs `unsafe`): if the service is `SIGKILL`ed without reaching `shutdown`
(e.g. `Supervisor::drop`), the agent survives until its stdin pipe closes (every ACP CLI exits on
stdin EOF; the mock does) — tested only indirectly (`Supervisor::drop` at the end of every suite test
leaves no `pgrep` survivor).

Environment: the agent inherits only `PATH`, `HOME`, `TMPDIR`, `LANG`, `USER` from the service's own
(cleared) environment plus `agent.env`; the host decides what to pass in `Launch.env`. The service
passes no secrets of its own.

## Residuals

- **No `PR_SET_DEATHSIG`** (`#![forbid(unsafe_code)]`): orphan prevention relies on stdin EOF + the
  explicit pgid kill on every service path. `rustix` 1.1.6 has no safe `parent_death_signal`.
- **Synchronous loop.** Until `child::run_concurrent` exists in `crates/scode-service`, a `cancel`
  cannot overtake a pending `prompt`; the host's per-request deadline (kill + quarantine + release) is
  the only bound on a turn that never interrupts. `cancel` already does the right thing when it runs.
- **No `CLOEXEC` on the host socket dup** created by `child::run` (`crates/scode-service`): the agent
  inherits it (observed as fd 4). It is a host-crate fix (`O_CLOEXEC` on `try_clone_to_owned`), not
  in this crate's scope; the agent cannot use it to impersonate the host (it is the same end of the
  socket the service writes replies on, and an agent that wrote to it could only corrupt its own
  replies).
- Symlinks are not resolved by the screen (see security review).
- `ThinkStreamFilter` is ported and unit-tested but the service does not advertise/accept
  `session/cancel` or `fs/*` client capabilities; `agents`/`commands` in `catalog` are best-effort
  legacy fields.
- The official schema was verified by reading `agent-client-protocol-schema` 1.26.1 sources
  (`v1/agent.rs`, `v1/client.rs`, `v1/tool_call.rs`, `v1/elicitation.rs`, fetched from crates.io into
  `$TMPDIR`); the crate itself is not a dev-dependency (it pulls `schemars`/`rmcp`), so the three
  pinned JSON examples in `tests/acp_wire.rs` are hand-written from those sources, not generated.
