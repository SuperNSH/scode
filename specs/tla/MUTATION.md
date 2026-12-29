# TLA+ mutation checks

A green TLC run only means the invariants held at the bounds. To show they are not vacuous, each
spec is mutated to violate the property it claims to protect; TLC must fail.

Run: 2026-12-14, tla2tools 2.19, Java 21, `/tmp/tla-mut` copies.

| Spec | Mutation | TLC result |
|---|---|---|
| `DocSync` | `Send` no longer requires `~pending` (send while the mirror lags) | `SendWasSynced` violated |
| `SaveWatch` | `Save` records `lastConsented = FALSE` even when the user consented | `NoUnconsentedOverwrite` violated |
| `LspSync` | `Apply` no longer requires `respondedAt[r] = clientVer` | `AppliedWasAnswered` violated |
| `ExtRpc` | `Timeout` allowed on completed ids and `Apply` allowed after timeout | `DoneDisjointTimedOut` violated |

## 2026-12-24 — audit v3 docs/spec sync (`research/notes/audit-v3-fix-docs-tla-sync.md`)

Run on copies under `$TMPDIR/tla-mut-docs-tla-sync` (never `/tmp`), tla2tools 2.19, Java 21, one TLC run per
mutant (`~/cache/tmp/mut-docs-tla-sync.py`); the originals are restored and `git status` shows only the
committed sync. Every mutant was killed by the invariant it was written for (the first violation found):

| Spec | Mutation | TLC result |
|---|---|---|
| `ServiceLifecycle` | `Timeout` without the `started` guard (deadline counts from the write) | `DeadlineAfterStart` violated — 22 states |
| `ServiceLifecycle` | `BumpGen` leaves the old waiters pending (waiting for the service to answer a cancel) | `NoStaleWaiter` violated — 53 states |
| `ServiceLifecycle` | `SpawnFail` quarantines the key (host-side failure treated as a service fault) | `QuarantineOnlyAfterRegister` violated — 6 states |
| `ServiceLifecycle` | `SpawnFail` leaves the key `Quarantined` without the flag | `QuarantineIsFlagged` violated — 6 states |
| `ServiceLifecycle` | `Reply` does not clear the started mark | `StartedInflight` violated — 54 states |
| `ServiceLifecycle` | `CancelNotice` unwinds the current generation's work too (loses a live waiter) | `TypeOK` violated (`pending ⊆ inflight`) — 604 states |
| `AcpApproval` | `Resume` without an allow of its own request | `NoWriteWithoutDecision` violated — 332 states |
| `AcpApproval` | `Ask` allowed for a request with a target outside the root | `OutsideRootNeverAsked` violated — 54 states |
| `AcpApproval` | `Answer` leaves the permission open | `DecisionAnsweredOnce` violated — 109 states |
| `AcpApproval` | `Resume` after cancel (phase guard widened, cancel guard dropped) | `NoWriteAfterCancel` violated — 334 states |
| `AcpApproval` | `AutoAllow` for a request naming no target | `AutoAllowNeedsInsideTarget` violated — 28 states |
| `AcpApproval` | `AutoAllow` with a target outside the root (only the first target checked) | `AutoAllowNeedsInsideTarget` violated — 37 states |
| `AcpApproval` | `UpdateWhileOpen` ends the turn (pre-H7 behaviour) | `UpdateIsNotFatal` violated — 27 states |
| `AcpApproval` | `QueueRequest` ends the turn (pre-H7 behaviour) | `QueueIsNotFatal` violated — 26 states |

`AcpCatalog`, `DocSync`, `ExtRpc`, `LspSync`, `SaveWatch`, `SearchCancel` were not touched by the sync.

### Pass 2 (same day: F2 scoped cancel + process-group notices, F3 scope enforcement)

The pass-1 rows above were re-run on the final model (`ServiceLifecycle` 1.7 M states per run, 45 s) and all kill
again; the new invariants get their own mutants (21 / 21 killed, `~/cache/tmp/docs-tla-sync-logs/mut-pass2*.log`):

| Spec | Mutation | TLC result |
|---|---|---|
| `ServiceLifecycle` | `CancelScope` settles every request in flight, whatever its scope (consistent over-cancellation) | `ScopedCancelOwnScopeOnly` violated — 787 states |
| `ServiceLifecycle` | `CancelScope` advances the generation (a scoped cancel behaves like `bump_gen`) | `NoStaleWaiter` violated — 787 states |
| `ServiceLifecycle` | `Fault` leaves the reported process groups alive | `GroupsKilledWithProcess` violated — 76 states |
| `ServiceLifecycle` | `Close` leaves the reported process groups alive | `GroupsKilledWithProcess` violated — 75 states |
| `AcpApproval` | the service is killed and the host does not kill the reported agent group | `AgentGroupEndsWithTurn` violated — 16 states |
| `AcpApproval` | `Finish` leaves the agent process group alive | `AgentGroupEndsWithTurn` violated — 15 states |
| `AcpApproval` | `Cancel` leaves the agent process group alive | `AgentGroupEndsWithTurn` violated — 14 states |

Commands (from a copy of `specs/tla`):

```sh
cp -r specs/tla /tmp/tla-mut && cd /tmp/tla-mut
# edit one guard per spec, then:
java -cp tla2tools.jar tlc2.TLC -cleanup -config DocSync.cfg DocSync.tla
```

The original specs are restored in the repo; mutations are not committed.

CI rule: when an invariant or action changes, rerun the corresponding mutation and paste the failure
into the PR. A green run alone is not acceptance.