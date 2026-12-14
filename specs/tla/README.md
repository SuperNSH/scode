# TLA+ specifications

Specs for concurrency/persistence boundaries, written before the code. See the workflow in
[docs/prd/120-testing-and-tla.md](../../docs/prd/120-testing-and-tla.md).

| Spec | Models | Status |
|---|---|---|
| `DocSync.tla` | shadow mirror → revision → LSP sync | TLC green (MaxLen=3, MaxRev=4) — 363 generated / 114 distinct |
| `SaveWatch.tla` | save vs external write vs conflict consent | TLC green (MaxRev=4) — 932 generated / 283 distinct |
| `LspSync.tla` | open/change/request/cancel/apply, close | TLC green (MaxVer=3, 2 reqs) — 13,701 generated / 2,461 distinct |
| `ExtRpc.tla` | host/extension calls, timeouts, restart | TLC green (MaxId=3) — 848 generated / 227 distinct |
| `SearchCancel.tla` | search workers, cancellation, stale results | TLC green (MaxQueue=2, Workers=2, MaxGen=2) — 112 generated / 31 distinct |

## Run

```sh
# requires Java 17+; tla2tools.jar from https://github.com/tlaplus/tlaplus/releases
cd specs/tla && ./run.sh          # or tools/tla/run.sh from the repo root
```

Last run: 2026-12-14, tla2tools 2.19, Java 21, all four configs green. The 2026-12-14 pass replaced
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
