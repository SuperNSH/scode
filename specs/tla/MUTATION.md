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

Commands (from a copy of `specs/tla`):

```sh
cp -r specs/tla /tmp/tla-mut && cd /tmp/tla-mut
# edit one guard per spec, then:
java -cp tla2tools.jar tlc2.TLC -cleanup -config DocSync.cfg DocSync.tla
```

The original specs are restored in the repo; mutations are not committed.

CI rule: when an invariant or action changes, rerun the corresponding mutation and paste the failure
into the PR. A green run alone is not acceptance.