# Audit v3 FOLLOW-UP — docs/spec sync (`fix/docs-tla-sync`, F4)

| | |
|---|---|
| Status | **done** — pass 1 (the audit v3 merges) and pass 2 (F2 `master` `534b1f7`, F3 `master` `d3b17c4`) landed; TLC 8/8; 21/21 mutations killed |
| Owner | docs-tla-sync subagent (pi `zai/glm-5.4`, terminal `t1jj`); orchestrator `t1fs` |
| Last updated | 2026-12-24 |
| Depends on | `/home/thragg/cache/audit-fix-followup-prompt.md` (F4; the owner decision, `research/notes/OWNER-DECISIONS.md` §E row 72), `research/notes/ROOT-CORE-SUMMARY.md` §16/§16.4, `research/notes/audit-v3-fix-{service,git,acp,pdf,img-archive,ext}.md`, `audit-v3-fix-ext-scope.md`, `audit-v3-fix-svc-m10-m16-m17.md` (the last two read from `/home/thragg/nsh/scode/research/notes/`), `research/notes/core-audit-v3-BLOCKER.md` |
| Branch / worktree | `fix/docs-tla-sync` @ `/home/thragg/nsh/scode-wt-fix-docs-tla-sync` (cut from `master` `2dca108`); 3 commits: pass 1 `db9b9fb`, pass 2a (F3) `f2139d7`, pass 2b (F2) the final one |

Verified = read in the worktree (`2dca108`, same code as `master` at the cut) or, for F2/F3, in `/home/thragg/nsh/scode` at
`d3b17c4` / `534b1f7` (read-only); run on this box: Linux 6.12, Java 21.0.11, tla2tools 2.19 (`TLA2TOOLS_JAR=
/home/thragg/nsh/scode/specs/tla/tla2tools.jar`, the jar is gitignored), `JAVA_TOOL_OPTIONS=-Xmx1g`, `TMPDIR=$HOME/cache/tmp`.
No cargo, no code edit, no UI/NSH file, no merge/rebase. Owned and touched: `docs/ARCHITECTURE-EXTENSIONS.md`,
`specs/tla/ServiceLifecycle.tla` + `.cfg`, `specs/tla/AcpApproval.tla` + `.cfg`, `specs/tla/README.md`, `specs/tla/MUTATION.md`,
`specs/tla/nightly/{README.md,ServiceLifecycle.two-docs.cfg}`, `research/notes/core-ext-host.md`, `research/notes/core-acp.md`,
`research/notes/OWNER-DECISIONS.md`, this note. Logs: `~/cache/tmp/docs-tla-sync-logs/` (`tlc-base.log`, `tlc-pass1-final.log`,
`tlc-pass2-final.log`, `mut-pass1.log`, `mut-pass2.log`, `mut-pass2-7.log`, `mut-docs-tla-sync.py`).

**Gate:** `cd specs/tla && ./run.sh` → exit 0, **8 / 8** green, run after every pass. Baseline on the untouched specs before any
edit: 8 / 8 with the README's counts. Final counts below. Mutation checks: **21 / 21 killed**, each by the invariant it was written
for (`specs/tla/MUTATION.md`; mutants on copies under `$TMPDIR/tla-mut-docs-tla-sync`, never `/tmp`).

**Red-first for a docs/spec pass.** There is no code to break; "red" is (a) for every doc statement the stale line it replaces
plus the code evidence (file:line) that contradicted it, and (b) for every new or changed invariant a mutant that TLC must
kill. "Green" is the TLC run and the edited files parsing.

## Items — pass 1 (the audit v3 merges, `db9b9fb`)

| id | file:line after | fix | test | red → green evidence |
|---|---|---|---|---|
| §2 C3 git trust | `docs/ARCHITECTURE-EXTENSIONS.md:35` (C3 row), `:39-47` (§2.1) | `open { root, trusted }`; untrusted = gix only, `gitVersion: null`, data ops `E_PERMISSION "repository not trusted"`; trusted = `-c log.showSignature=false`, `--literal-pathspecs`, every `filter.<driver>.*` blanked (enumerated at open) | read | red: the row said only "child self-sandbox"; `research/notes/core-git.md:181` "recorded, not enforced" — contradicted by `services/scode-git/src/service.rs:146,186`, `src/git.rs:68-79,263-284` (`audit-v3-fix-git.md` C1) → green: §2.1 table |
| §5.2 `diff_text` | `:141-160` (frame table), §5.4 archive/img tables | "structured services send `payload_len = 0`" replaced by the payload-kind table; `diff_text` returns `{ path, staged, binary, truncated, len, sizeBytes, patch }` — the patch is `result.patch` JSON, never raw payload bytes | read | red: `services/scode-git/src/service.rs:9,329-330` → green |
| §5.2 payload_json | `:141-160`, `:173-182` rule 1 | `payload_json: "params" \| "result"`; pixel frames never split | read | red: `crates/scode-service/src/frame.rs:30,114,150` absent from the doc → green |
| §5.2 `started` + deadline | rule 3 | `{"id","gen","started":true}` before dispatch; deadline from the notice; `Channel::recv_reply()` | read + TLC | red: `supervisor.rs:322-340,804,1293`, `wire.rs:347-360` → green |
| §5.2 reply-too-large + capped errors | rule 2 | `MAX_ERROR_MESSAGE = 4096`, `MAX_ERROR_DETAIL = 16 384`, code kept; fallback `E_UNSUPPORTED "reply too large"` same id/gen, service up | read | red: `wire.rs:79-91`, `child.rs:419-449` → green |
| §5.2 cancel by `bump_gen`/loop | rule 4 | waiters released on the host; `cancel { gen }` via `try_send_frame` (never blocks); answered by the loop (`{ cancelled }`, `CancelHook`); stale replies dropped | read + TLC | red: `supervisor.rs:286-302,376-398`, `child.rs:194-200,315-328` → green |
| §5.2 spawn failure, framing refusal, close race, EINTR, identity | rules 5–7 | thread-start failure → service taken back, key free, `E_IO`; unframable request → `E_PARSE`, not sent; request racing close → `E_CANCELLED "service closed"`; EINTR retried; `Launch::with_identity` | read + TLC | red: `supervisor.rs:762-798,817-830,856`, `channel.rs:289` → green |
| §5.2 memory limit | rule 8 | `systemd-run --user --scope … -p MemoryMax=N`, probe at `Supervisor::new`, `Applied` / `MemtagOnly`, never refuses a spawn | read | red: "cgroup v2 `memory.max` when available"; `cgroup.rs:6,23-48,96-150`, `supervisor.rs:559-585,658-666` → green |
| §5 archive | `:198-211` (§5.4 archive table) | flat sorted index, `tree`/`list` `truncated`, `MAX_TREE_NODES = 100 000`, `REPLY_BUDGET = 8 MiB`, ≤ 32 MiB for 200 001 nodes, inflate position kept, no ratio refusal, truncated deflate `E_PARSE` | read | red: `services/scode-archive/src/caps.rs:28,37`, `listing.rs:242,368-405`, `service.rs:5-13` → green |
| §5 img | `:213-219` (img table) | `tiles` reply `{ tiles, truncated, … }`, `MAX_TILES = 16 384`, viewport-only plan, `MAX_DIMENSION = 2^31 − 1` refusal | read | red: `services/scode-img/src/tiles.rs:97-145`, `header.rs:10-11,180-185`, `main.rs:262-269` → green |
| §5.3 pdf | `:221-233` (pdf table + memory discipline) | `find` reply (`rects`, caret `range`, `previewCut`), `open` `encrypted`/`passwordRejected`/`wasEncrypted`/`exactSizes`, `truncated`/`textTruncated`, three backstops (256 MiB decoded, 512 MiB live with caches freed first, 1 GiB allocator hard cap), `MAX_RENDER_BYTES` | read | red: `services/scode-pdf/src/open.rs:17-20,73-77,101-110`, `search.rs:33,252-266`, `text.rs:17-35,73,96-97,154-155`, `memory.rs:31-46`, `render.rs:23,136-144` → green |
| §6.3 sandbox as built | `:255-267` | font dirs by explicit grant, Landlock scopes, seccomp list, systemd scope, deadline from `started`, CLOEXEC invariant; `scode-acp` unsandboxed exception | read | red: `audit-v3-fix-service.md` M11/M13 + LOW `~` font dirs; `core-acp.md` "No self-sandbox" → green |
| §6.4 ACP | `:269-293` | non-blocking `prompt` (`running`), streaming `events`, queued `permission`/`answer`, `cancel` = `bump_gen`, error turns in `events`, 3 threads; permission-screen table | read + TLC | red: `services/scode-acp/src/service.rs:1-31`, `permission.rs:281-360`, `turn.rs:757-800,1081-1109`, `main.rs:26` → green |
| §6.4 extensions | `:295-306` | receipts carry `digest`; `INSTANTIATION_EPOCH_TICKS` gone; 1 MiB document in one frame; store memory cap; cancelled broadcast; `REPLY_GRACE` | read | red: `crates/scode-ext/src/receipt.rs:62,183`; `grep -rn INSTANTIATION_EPOCH_TICKS` → 0 hits → green |
| §7.2 Flow B | `:346-356` | steps 3 and 6 name the as-built `open` / `find` shapes | read | red: old shapes → green |
| `core-ext-host.md` | D12, D16–D20 | D12 superseded; digest; instantiation budget; scope (closed in pass 2); cancelled broadcast; `REPLY_GRACE` | read | red: D12 "the child loop discards payloads" → green |
| `core-acp.md` | wire table, Concurrency, Kill path, Permission screen, Events, TLA+, residuals | serial loop → `run_concurrent`; symlink/no-target rules; TLA+ rows | read | red: "`child::run` was used", "no target → read-only `Allow`", "Symlinks … **not** resolved" → green (old text kept as *Was*) |
| `ServiceLifecycle.tla` | `:68` Fault, `:86` Spawn, `:118` SpawnFail, `:136` Request, `:152` Started, `:163` Reply, `:186` BumpGen, `:197` CancelNotice, `:268` Timeout, `:346-379` invariants | `started`/`announces`/`registered`; `SpawnFail`, `Started`, `CancelNotice`; `Timeout` needs `started`; every existing action and invariant kept; cfg +5 invariants | TLC + 6 mutations | red (baseline model): `Timeout` enabled right after `Request` (the M14 queue-time bug), no spawn-failure path, no loop-level cancel action → green: 35 487 / 6 212; mutants 1–6 killed |
| `AcpApproval.tla` | `:61` QueueRequest, `:68` UpdateWhileOpen, `:75-104` Deny/AutoAllow/Ask/Answer, `:106` OpenQueued, `:115` Resume, `:163-177` invariants | resolved target sets (no target → Ask even under `autoApprove`; any outside → Deny), `autoApprove`, queued requests, updates while open, `allowed`/`written` counters; stray heredoc after `====` removed; cfg +3 invariants | TLC + 8 mutations | red (baseline): `RequestPermission` only with `permission = "absent"`, scalar `target`, `no target` unrepresentable → green: 5 428 / 2 882; mutants 11–18 killed |

## Items — pass 2 (F3 `d3b17c4` in `f2139d7`, F2 `534b1f7` in the final commit)

| id | file:line after | fix | test | red → green evidence |
|---|---|---|---|---|
| §6.4 extension `scope` (F3) | `docs/ARCHITECTURE-EXTENSIONS.md:308-331` (scope table, pattern grammar, requests, enforcement table, `event` reply), `:303-306` (rows: cancelled broadcast, guest error cap, scope), `:267` (C4 pointer in §6.3) | grammar `global` / `workspace:<id>` / `roots:<pattern>`; `*`, `?`, `**`, directory prefix, `file:` + `localhost`, percent-decoded, lexical normalisation, other schemes never covered, no filesystem access; `workspaceId` on `install`/`call`/`event`/`document`; enforcement: install parse + workspace match, `document` **never refused**, `call`/`event` gated only for `workspace:`, `editor.read` refusal `denied: scope …` surfaced as `E_PERMISSION "editor.read outside the granted scope"`, broadcast `skipped` + `skippedReasons[id] = "scope"`; `skippedReasons` always present; 16 KiB guest error cap; compatibility (one deliberate breaking case, fixed at install) | read | red: `crates/scode-ext/src/scope.rs:17-23` (`MAX_SCOPE_BYTES = 1024`, `MAX_WORKSPACE_ID_BYTES = 256`, `MAX_PATH_BYTES = 4096`, `REFUSAL_PREFIX`), `wasm/mod.rs:49` (`MAX_GUEST_ERROR_BYTES = 16 KiB`), `services/scode-ext-host/src/service.rs:7-12,70-73,183-209,691,783` (`master` `d3b17c4`) → green |
| `core-ext-host.md` (F3) | D18 closed; D21 (`:66`, scope refusal — D14's sibling; push never refused because of R4), D22 (`skippedReasons`), D23 (guest error cap); R4 annotated | | read | red: D18 said "stored, not enforced" → green |
| §5.2 scoped cancel (F2) | `:177-178` (rule 4, "Scoped cancel (M16, as built)") | optional `scope` in the request header (absent = today's bytes, always in the header); `cancel { gen, scope }` fires only matching registrations (queued → `E_CANCELLED "cancelled before start: <scope>"`, running → `CancelToken`), bumps nothing; `{ cancelled: n }`; `ServiceHandle::cancel_scope(&str) -> bool` (best effort, waiters stay registered); `Supervisor::request_scoped`; unscoped unchanged; compatibility (new host + old service over-cancels that generation; `child::run` ignores scopes) | read + TLC + 2 mutations | red: `crates/scode-service/src/wire.rs:55-72` (`Request.scope`, `scoped`), `supervisor.rs:317,903`, `child.rs:187-248,545,619-621` (`master` `534b1f7`) → green |
| §5.2 process-group notices (F2) | `:184` (rule 10), `:161` (notice row in the frame table), `:264` (§6.3 orphan row), `:248` (§6.1 tab closed), `:278` + `:293` (§6.4 acp `cancel` row, agent group sentence) | `{"notice":"pgid","pgid":N}` / `pgid_clear`; `ipc::as_notice` (`Started`, `Pgid`, `PgidClear`), `Channel::recv_reply()` skips all three; `child::Notices` via `Dispatch::set_notices`; host rule: register iff a member descends from the service, ignore `0`/`1`/own/host/non-descendant groups, `pgid_clear` forgets, `SIGKILL` on close/fault/deadline/hidden timer/drop and once more after the reap; compatibility (new service + old host faults; ship together); limits (reparented leader, recycled pid) | read + TLC + 2 mutations | red: `wire.rs:384-424`, `channel.rs:205`, `child.rs:40,324,482`, `supervisor.rs:413-491,1087-1116,1460,1517` → green |
| §5.2 CLOEXEC resolved (F2) | `:183` (rule 9) | option 1 accepted: `tests/fd_inheritance.rs` pins "a service sees exactly 0 document, 1 socket, 2 `/dev/null`" with a control that shows an un-flagged fd | read | red: `research/notes/core-audit-v3-BLOCKER.md` status "resolved (Option 1 accepted, 2026-12-24)" on `master` → green |
| `core-acp.md` (F2) | residual "No `PR_SET_DEATHSIG`" rewritten; "Synchronous loop" residual closed; TLA+ rows | | read | red: "orphan prevention relies on stdin EOF + the explicit pgid kill" → green: the `pgid` notices close the SIGKILL case (0 survivors, `services/scode-acp/tests/pgid_notice.rs`) |
| `ServiceLifecycle.tla` scoped cancel | `:56-57` (`Scopes`, `Groups`), `:95-105` Request carries `reqScope`, `:196-207` `CancelScope(d, s)`, `:374` `ScopedCancelOwnScopeOnly` | `reqScope[d][id] ∈ {0} ∪ Scopes` (0 = no scope), `errorByScope[d][id] ∈ {0} ∪ Scopes` (the scope whose cancel settled it); `CancelScope` removes every in-flight request of scope `s` (queued or running, any generation), errors the pending ones once, touches neither `gen` nor other scopes; constants unchanged | TLC + 2 mutations | red (pass-1 model): no scoped cancel existed; a mutant that cancels every request in flight would have been invisible → green: `ScopedCancelOwnScopeOnly` (787 states), a mutant that bumps the generation is caught by `NoStaleWaiter` (787) |
| `ServiceLifecycle.tla` process groups | `:209-223` `Pgid(d, g)` / `PgidClear(d, g)`, `:93`, `:250` (Fault/Close clear `groups`), `:379` `GroupsKilledWithProcess` | `groups[d] ⊆ Groups` = reported, not yet cleared descendant groups (ignored notices are not modelled); every kill of the service's group kills them | TLC + 2 mutations | red (pass-1 model): nothing tracked → green: `GroupsKilledWithProcess` catches a `Fault` (76 states) and a `Close` (75) that leave the groups alive |
| `AcpApproval.tla` agent group | `:144` `AgentExit`, `:167-171` `ServiceKilled`, `:44-52` StartTurn spawns, `:206` `AgentGroupEndsWithTurn` | `agentGroup` = the agent's reported process group exists; `StartTurn` sets it; `Finish`/`Cancel` clear it (the service kills and reports `pgid_clear`); `ServiceKilled` (SIGKILL from outside, deadline, drop) clears it **because the host kills the reported group** and marks the turn cancelled (nothing runs after); cfg +1 invariant | TLC + 3 mutations | red (pass-1 model): the agent's fate under a dead service was not representable → green: `AgentGroupEndsWithTurn` catches a host that does not kill the reported group (16 states), a `Finish` (15) or a `Cancel` (14) that leaves the group alive |

## Spec changes in detail

**`ServiceLifecycle.tla`.** *Pass 1:* new variables `started[d] ⊆ Ids` (jobs the service announced it began; for a service that
never announces `Request` marks the job started at once — the deadline then counts from the write, as in the code's
`waiter.deadline(enqueued)`), `announces[d] ∈ BOOLEAN` (chosen at `Spawn`), `registered[d] ∈ BOOLEAN` (threads started since the
last spawn). New actions `Started(d, id)`, `CancelNotice(d)` (the loop answers the cancel and unwinds old-generation work without
a reply; no waiter exists for it), `SpawnFail(d)` (`Spawning → Closed`, nothing else changes). `Reply` and `Timeout` need
`started`; `Fault`/`Close` clear `started`. *Pass 2:* `reqScope`, `errorByScope`, `groups[d] ⊆ Groups`, actions `CancelScope(d, s)`,
`Pgid(d, g)`, `PgidClear(d, g)`; `Fault`/`Close` clear `groups`. Invariants kept verbatim: `TypeOK` (+ conjuncts),
`PendingWasSent`, `NoReplayWithoutRelease`, `StaleNeverDelivered`, `QuarantineIsSticky`, `SettledOnce`, `ReaperOnlyWhenActive`,
`OneProcessPerDocument`, `HiddenTimerBounded`; properties unchanged. New: `StartedInflight`, `DeadlineAfterStart`
(`ENABLED (Timeout(d, id)) ⇒ id ∈ started[d]` — TLC evaluates `ENABLED` of an action in an invariant; the `<A>_vars` form does not
parse under `ENABLED`, verified with a scratch probe), `NoStaleWaiter`, `QuarantineIsFlagged`, `QuarantineOnlyAfterRegister`,
`ScopedCancelOwnScopeOnly`, `GroupsKilledWithProcess`. Constants unchanged (`Docs = {0}`, `MaxGen = 2`, `MaxReq = 2`,
`HiddenLimit = 3`); `Scopes == {1, 2}` and `Groups == {10, 11}` are fixed sets inside the module.

**`AcpApproval.tla`.** *Pass 1:* `target` → `targets ∈ SUBSET {"inside","outside"}` (the *resolved* targets), `autoApprove` chosen
at `StartTurn`, `requests`/`answers`/`queued ∈ 0..1`/`updates ∈ 0..2`, `allowed`/`written` counters replace the `written` flag.
`AutoAllow` needs `targets ≠ {}`, all inside, and (`tool = "read"` ∨ `autoApprove`); `Ask` covers no-target and non-read-only
inside; `Deny` any outside. `QueueRequest` (≤ 1 queued, ≤ 2 requests a turn), `UpdateWhileOpen`, `OpenQueued`; `Finish` needs
`queued = 0`. *Pass 2:* `agentGroup`, `AgentExit`, `ServiceKilled`. Invariants kept: `TypeOK` (+ conjuncts), `CancelledEndsTurn`,
property `NoWriteAfterCancel`. Changed because the model changed: `NoWriteWithoutDecision = written ≤ allowed` (the single-request
form cannot hold once a second request opens after tool 1 ran), `OutsideRootNeverAsked = (pending ∧ asked) ⇒ ∀ t ∈ targets:
t = "inside"` (a no-target request *is* asked by design — H8 — so `targets ≠ {}` had to go), `DecisionAnsweredOnce` per request
(`answers ≤ requests ≤ 2`, `pending ⇒ answers < requests`, host decision ⇒ ≥ 1 answer). New: `AutoAllowNeedsInsideTarget`,
`UpdateIsNotFatal`, `QueueIsNotFatal`, `AgentGroupEndsWithTurn`. No constants.

## Protocol (final — copy for a doc writer)

Lives in `docs/ARCHITECTURE-EXTENSIONS.md`: **§5.2 "Protocol rules as built" 1–10** (payload_json and the pixel-frame rule; capped
errors + `E_UNSUPPORTED "reply too large"`; `started` + deadline; cancel = `bump_gen`, plus the **scoped cancel** — request
`scope`, `cancel { gen, scope }`, `cancel_scope`, `request_scoped`, compatibility; host-side failures; EINTR; identity;
`systemd-run --user --scope`; CLOEXEC invariant; **process-group notices** — `pgid`/`pgid_clear`, descendant-only registration,
kill points, compatibility, limits), the frame table (notice frames), **§5.4** (archive, img, pdf reply shapes with bounds),
**§6.4** (ACP turn protocol table, permission screen table, extension host table, **consent scope enforcement**: grammar, pattern
rules, `workspaceId` on four ops, enforcement table, `event` reply with `skippedReasons`, 16 KiB guest error cap), **§2.1**
(git/acp trust gates). Compatibility summary: additive on the wire except (1) a `started`/`pgid`/`pgid_clear` frame a raw-frame
host must skip (`Channel::recv_reply()`), (2) git `open` without `trusted` now answers `E_PERMISSION` on data ops until re-sent,
(3) ACP `prompt` returns `running` (a host that does not follow `events` sees no result), (4) a `workspace:<id>` extension needs
its `workspaceId` (refused at install), (5) a new service + old host faults on notices (ship together), (6) new host + old service
over-cancels on a scoped cancel (never an error).

## TLC results per spec (final, `./run.sh` exit 0)

| Spec | Result | States (generated / distinct) | Changed |
|---|---|---|---|
| `AcpApproval` | green | 12 604 / 4 040 (depth 14) — pass 1: 5 428 / 2 882 | yes |
| `AcpCatalog` | green | 40 / 24 | no |
| `DocSync` | green | 363 / 114 | no |
| `ExtRpc` | green | 848 / 227 | no |
| `LspSync` | green | 13 701 / 2 461 | no |
| `SaveWatch` | green | 6 564 / 1 202 | no |
| `SearchCancel` | green | 126 / 28 | no |
| `ServiceLifecycle` | green | 1 734 249 / 205 240, 45 s — pass 1: 35 487 / 6 212; before: 11 912 / 2 337 | yes |

## Not reproduced / disproved

| item | proof | changed? |
|---|---|---|
| `specs/tla/ServiceLifecycle.tla` "models `cancel` as a request answered by the service" (`audit-v3-fix-acp.md` follow-up 1) | read: the baseline spec had no `Cancel` request action; `BumpGen` already released waiters on the host. What was missing is the loop-level handling (now `CancelNotice`) and the `started`-anchored deadline | spec changed anyway (the other two items) |
| `ENABLED <A>_vars` under TLC | disproved as a syntax: parse error "Encountered … token `<`"; `ENABLED (A)` parses and behaves as enabledness-of-action (probe: a wrong predicate violated at the state where the action was enabled) | — |
| ACP "a command in `rawInput` is never auto-approved" as a universal statement | not quite: `permission::decide` checks `read_only` before `command`, so a read-only *kind* with a `command` is allowed (`services/scode-acp/src/permission.rs:345-357`; the H8 test uses `edit` and `execute`) | no code (follow-up 2); the spec header says commands are not modelled |
| M10 "fds leak into services" (F2's own record, repeated here because §5.2 rule 9 cites it) | `tests/fd_inheritance.rs`: on the pre-change tree the invariant already held (Option 1's claim); the control shows the probe detects an un-flagged fd | test only (F2) |

## Follow-ups

1. **ACP screen order (`services/scode-acp/src/permission.rs:345-357`, not my file):** `decide` returns `Allow` for a read-only `kind`
   before it looks at `command`; swapping the two checks makes "a command is never auto-approved" unconditional (one-line change plus a
   test with `evaluate(Some("read"), Some("read"), &["src/x"], Some(&json!({"command": "x"})), true, roots)`). LOW.
2. **Nightly `ServiceLifecycle.two-docs.cfg` is no longer tractable** at `Docs = {0, 1}` with the pass-2 model (one document alone is
   1.7 M states; the pass-1 model's two-document run passed 11 M distinct states in 15 min and was still growing). Decide: run the
   nightly with `MaxReq = 1` (keeps both documents and the reaper interleaving, drops the two-request queueing that the CI config
   still covers), or accept the CI bounds. **Process lesson:** never run `tlc2.TLC -cleanup` in a directory where another TLC run is in
   progress — it deleted that run's `states/` pool (my own pass-2 check killed the pass-1 nightly at 17:47).
3. **`docs/prd/070-extensions.md` §7** should carry the consent-scope protocol (`audit-v3-fix-ext-scope.md` names it); not an owned
   file of this workstream.
4. **`research/notes/core-git.md:181`** ("recorded, not enforced") is superseded by §2.1; the note is `fix/git`'s file — one line for
   its owner.
5. **acp and scoped cancels** (from the F2 note): acp registers its turn canceller per generation (`track`); a host that wants to cancel
   one turn by scope needs `track_scoped(.., Some("turn"), ..)` — not asked for; §6.4 says so.
