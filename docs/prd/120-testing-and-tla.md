# 120 — Testing, fuzzing and the TLA+ workflow

| | |
|---|---|
| Status | Draft |
| Depends on | [030](030-architecture.md), [specs/tla/README.md](../../specs/tla/README.md) |
| Owns | Test pyramid, TLA+ process, traceability, CI matrix, release gates |
| Last updated | 2026-12-14 |

## 1. Test pyramid

| Layer | What | Tool | Runs |
|---|---|---|---|
| Unit | Pure functions, conversions, config merge, path rules | `cargo test` | every PR |
| Property | Edits/deltas/undo invariants, UTF-16 conversion, selection mapping | `proptest`, `arbitrary` | every PR |
| Model-based | `scode-doc` mirror vs a simple reference model under random edit streams | `proptest` state machine | every PR |
| Integration (Rust) | Index/search/LSP framing/save conflicts with temp dirs and mock servers | `cargo test`, `assert_fs` | every PR |
| UI (headless) | Workbench flows, Editor wiring, palette, tabs | `nsh test` | every PR |
| UI (target) | Real platform input/IME, GTK/Xvfb, TUI cells | `nsh test --target …` | nightly / labelled |
| Golden | Token classes, layout snapshots (TUI), diagnostics rendering | snapshot files | every PR |
| Fuzz | File parser inputs, LSP messages, config JSON, search queries, path normalization | `cargo-fuzz` | nightly |
| Performance | See [100-performance.md](100-performance.md) | Divan/Criterion/iai | PR + nightly |
| Security | Sandbox refusals, path traversal, signature checks | integration tests | every PR |

## 2. Required tests per crate

| Crate | Must have |
|---|---|
| `scode-proto` | UTF-8/UTF-16 round-trip properties; range validation; error codes stable |
| `scode-doc` | Diff correctness vs reference; length invariant; stale revision handling; 10 MB/100 MB cases |
| `scode-index` | Ignore parity, ranking determinism, watcher batch application, LMDB reset |
| `scode-search` | Literal/regex equivalence on fixtures, cancellation, binary skip, ast-grep patterns/fixes |
| `scode-lsp` | Framing, cancellation, versions, position conversion, rename atomicity, restart backoff |
| `scode-syntax` | Incremental == full parse after edits; query budgets; pack loading failures |
| `scode-workspace` | Atomic save, conflict detection, encoding/EOL matrix, trust gating, session migration |
| `scode-ext` | Manifest validation, capability refusals, fuel/epoch kill, host restart |
| `scode-native` | Event wiring by request id, stale drops, panic catch, no NSH types in cores |

## 3. TLA+ workflow

### When a spec is required

Write/extend a TLA+ spec **before** implementation when a change involves:
1. two or more concurrent actors (threads/processes/users) sharing state;
2. asynchronous messages with ordering, retries, cancellation or timeouts;
3. persistence with crash/recovery or external writers;
4. a protocol another party (extension, LSP server) can violate.

Examples: document mirror/sync, save vs watcher, LSP request lifecycle, extension RPC, search
cancellation. Pure functions, UI layout and parsers do not need specs.

### Process

1. **Model the real state**, not the code structure: variables for documents, versions, queues,
   flags. Keep it small enough for TLC (≤ 10^7 states at the documented bounds).
2. **Actions** correspond to API calls or message handlers, named exactly as the Rust functions
   (`Observe`, `ApplyLocal`, `Resync`, `DidChange`, `Cancel`, `ApplyResponse`).
3. **Invariants** are safety properties: no lost delta, version monotonicity, no stale apply,
   mirror length equality, no double-apply, no write outside workspace.
4. **Temporal properties** where relevant: eventual sync after quiescence (`<>[]`), no permanent
   stuck state (`[]<>(ready \/ failed)`).
5. **Config** with small constants (`Docs = 2`, `Edits = 2`, `Servers = 1`, `MaxRev = 3`), plus a
   larger nightly config.
6. **Run TLC** in CI (`tools/tla/run.sh`), fail on violation or deadlock. Apalache is optional for
   bounded symbolic checks of the same modules.
7. **Traceability:** every action maps to a Rust function and at least one property test. The table
   lives in the module README and is updated with the code.
8. **Change discipline:** a behavior change that alters an action, invariant or fairness assumption
   updates the spec in the same PR; CI runs specs for touched modules.

### Review checklist

- [ ] Model matches the Rust state machine (variables ↔ structs, actions ↔ fns).
- [ ] Bounds are small but exercise every action (coverage via TLC stats).
- [ ] Invariants fail when deliberately broken (mutation test of the spec). The 2026-12-14 pass
      replaced four vacuous invariants (send/save/apply/at-most-once); keep this check in CI.
- [ ] Deadlock freedom or an explicit terminal state.
- [ ] Traceability table complete; property tests named after actions.
- [ ] Spec runtime < 2 min on CI hardware.

## 4. Spec index

| Spec | Models | Key invariants | Rust |
|---|---|---|---|
| `DocSync.tla` | Editor value → mirror → revision → LSP sync; resync | mirror length equals Editor; revisions monotonic; no lost delta; no stale apply | `scode-doc`, `scode-native` |
| `SaveWatch.tla` | Save, external write, watcher event, conflict resolution | never overwrite without consent; saved revision matches bytes; no lost backup | `scode-workspace` |
| `LspSync.tla` | didOpen/change/close, request/response, cancel | server version ≤ client; cancelled responses never applied; no change for closed doc | `scode-lsp` |
| `ExtRpc.tla` | Host↔extension calls, timeouts, restart | at-most-once side effects per id; no response after timeout applied; state restored after restart | `scode-ext` |
| `SearchCancel.tla` (planned, M2) | Search workers, cancel, stale results | no results after cancel acknowledged; bounded queue | `scode-search` |

Modules and configs live in `specs/tla/`; the shared [README](../../specs/tla/README.md) holds the
bounds, TLC results and the traceability table.

## 5. UI testing details

- Headless is the default (`nsh test`); each test gets a fresh engine, 390×844 or a desktop size set
  explicitly. Use `app.workCounts()` and `app.layout()` for structural assertions.
- Deterministic steps: no sleeps; `waitFor` selectors; manual clock for debounce tests.
- Real-platform jobs: macOS self-hosted for IME/screenshots; Linux `xvfb-run -a nsh test --target linux`
  for GTK correctness; TUI for Cell snapshots.
- Golden screenshots only on real-platform jobs; store under `tests/golden/<platform>/`; diff with a
  perceptual threshold and a human-approved update workflow.
- Accessibility: assert roles/labels in headless; manual screen-reader checklist per release.

## 6. Fuzzing

Targets (nightly, 10 min each):
- `scode-lsp`: JSON-RPC framing + message decode + position conversion.
- `scode-workspace`: config JSONC, encoding detection, path normalization.
- `scode-search`: regex/pattern parser and matcher (bounded).
- `scode-ext`: manifest + host call decoder.
- `scode-doc`: random edit streams (also property tests).

Corpus in `fuzz/corpus/<target>`; crashes are release blockers; OSS-Fuzz later if warranted.

## 7. CI matrix

| Job | OS | What |
|---|---|---|
| `rust-unit` | Linux | fmt, clippy `-D warnings`, test workspace |
| `rust-macos` | macOS arm64 | test + app build |
| `ui-headless` | Linux | `nsh test` all suites |
| `ui-linux-real` | Linux | `xvfb-run -a nsh test --target linux` (nightly) |
| `ui-macos` | macOS | `nsh test --target macos` (nightly, IME) |
| `perf-pr` | Linux container | Divan/iai + 10k smoke |
| `perf-nightly` | macOS + Linux dedicated | full budgets |
| `tla` | Linux | TLC on changed specs + nightly all |
| `fuzz` | Linux | nightly |
| `security` | Linux | cargo-deny, cargo-vet, sandbox tests |
| `nsh-compat` | Linux | run NSH `tests/compat` apps on every NSH bump; adopt `cargo xtask compat` once `nsh-compat` records a release |
| `package` | per OS | `nsh package`, signature verify, smoke launch |

Release gates:
1. All P0 feature acceptance tests green on macOS + Linux; the NSH compat suite passes on the pinned NSH version.
2. TLA specs green; property tests green.
3. Perf budgets met (hard fails block).
4. Security suite + dependency audit clean.
5. 24-hour soak: no crash, no leak > 5% RSS, no idle CPU.
6. Recovery drill: kill -9 during save, restore backup, no data loss.

## 8. Test data

- Fixture repos under `tests/fixtures/` (small, licensed) + generated large files (gitignored).
- LSP mock server: scriptable JSON-RPC over stdio, supports delays, malformed messages, crashes,
  capability variants; used in integration and UI tests.
- Extension fixtures: hello-world WASM, todo-highlight, malicious (fs escape, infinite loop).
- Editing traces: `josephg/editing-traces` fetched by a script, not committed.

## 9. Flakiness policy

- Any test failing twice in 30 days without a code change is quarantined with an owner and a date.
- UI tests must not depend on wall-clock timing; use manual clock and explicit waits.
- Perf tests use medians and instruction counts; wall-clock PR gates are advisory except the 10k
  smoke.
- No retry-until-green: retries are reported in the run summary and tracked.

## 10. Acceptance criteria

1. The matrix runs on every PR (fast subset) and nightly (full), with published artifacts.
2. Every crate has the §2 tests; coverage of core crates ≥ 80% lines (not a substitute for property
   tests).
3. TLA specs run in < 2 min and are mutation-tested (invariant violations detected).
4. A seeded bug in each critical path is caught by a test (documented drill per release).
5. Release gates are automated and block on failure.