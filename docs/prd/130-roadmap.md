# 130 — Roadmap, demos and agent staffing

| | |
|---|---|
| Status | Draft |
| Depends on | [010](010-product-scope.md), [100](100-performance.md), [120](120-testing-and-tla.md) |
| Owns | Milestones, demos, staffing, critical path, risk register |
| Last updated | 2026-12-14 |

## 1. Guiding constraints

- One vertical slice at a time; every milestone ends with a runnable app and a demo script.
- Performance and correctness gates are part of the milestone, not a later phase.
- No feature without a PRD line and a test; no crate without a benchmark.
- Agents do grunt work; one orchestrator owns boundaries, ADRs and reviews.

## 2. Milestones

### M0 — Research + PRD (current)

Deliverables: this doc set, reference mining, NSH capability report, fff assessment, TLA+ workflow,
benchmark plan, spike scopes.

Exit: PRD reviewed and approved; open questions assigned; spikes scoped with owners.

### M1 — Thin vertical slice (4–6 agent-weeks)

Scope:
- NSH mixed app shell: window, workbench layout, explorer, tabs, status bar, command palette.
- `Editor` integration: open file, type, select, undo, find, save, reload.
- Upstream `onChange({value, edits})` patch + echo; `scode-doc` mirror; `scode-workspace` local FS +
  save; `scode-index` (fff) quick open.
- One language pack (Rust) with tree-sitter highlighter; LSP diagnostics for Rust.
- **Workspace trust gate before the first LSP spawn** (prompt, restricted mode, test).
- Perf harness v0 (10k fixture, keystroke/frame, startup).

Exit criteria:
- Demo: open `scode` repo, Ctrl+P to `scode-doc/src/lib.rs`, type, undo, save, see diagnostics.
- Keystroke p95 ≤ 16 ms at 10k lines; startup p95 ≤ 500 ms; no crash in a 30-min session.
- Untrusted folder spawns no LSP/extension (headless test).
- Spikes S1–S4 pass or have written fallbacks.

### M2 — IDE core (6–8 agent-weeks)

Scope:
- LSP: completion, hover, definition, references, rename, format, code actions (TS + Rust + Python).
- 6 language packs; folds/brackets and Editor auto-indent (grammar indent only if U10); outline P1.
- Workspace search (`grep-searcher`/`grep-regex`) with include/exclude; find/replace; multi-cursor polish.
- Settings JSON + UI for common keys; keybinding editor; themes.
- TLA: `DocSync`, `SaveWatch`, `LspSync` green; property tests wired.

Exit:
- Demo: fix a failing test using only scode (search → open → completion → rename → format → save).
- Completion render p95 ≤ 80 ms; search first results ≤ 1.5 s / 100k files.
- No stale diagnostics/completion after rapid typing (test).

### M3 — Workspace hardening (4–6 agent-weeks)

Scope:
- External change/conflict flows, encoding/EOL matrix, large-file modes, backups/recovery.
- Session restore, crash recovery, recent workspaces. Multi-window stays P2 (scope doc wins).
- Index memory caps, watcher overflow rescan, settings precedence, CLI/single-instance.
- Perf budgets in nightly CI; 24-hour soak.

Exit:
- 100 MB file opens read-only in ≤ 1.5 s; 10 MB edit path holds p95.
- kill -9 during save loses no data (drill).
- 30-min dogfood on a 50k-file repo: zero crashes/lost edits.

### M4 — Extensions (6–8 agent-weeks)

Scope:
- `scode-ext` WASM host (wasmtime 50.0.4 direct, component model), host process, API v1 (commands/status/decorations/diagnostics/read/config/
  storage), manifest/permissions, signed `.scx`, example extension.
- Extension panel UI; capability prompts; host crash/restart; `ExtRpc.tla` green.
- `.nshpkg` UI slot prototype (P2 behind flag).

Exit:
- `todo-highlight` example passes end-to-end; infinite-loop extension is stopped; sandbox refusal
  suite green.
- 10 extensions / 5 active overhead ≤ 100 ms and ≤ 64 MB.
- Security review of host ABI.

### M5 — Beta (6–10 agent-weeks)

Scope:
- Windows port (Win32 + DirectWrite + TSF IME), installers, update manifest/signing.
- Accessibility pass (screen reader, keyboard-only), high-contrast theme.
- Docs site, onboarding, issue templates, crash report flow (local).
- VS Code compatibility spike report (Bun host subset), no shipping commitment.

Exit:
- Perf contract met on macOS + Linux; Windows meets correctness + smoke perf.
- 5 external beta users complete the UX script without help.
- Signed, notarized installers; update round-trip verified.

### M6 — 1.0 (4–6 agent-weeks)

Scope:
- Bug burn-down, perf hardening (PGO/BOLT if measured), security review, 30-day dogfood.
- Release checklist automation; revocations; support matrix; `SECURITY.md`.

Exit:
- All release gates in [120-testing-and-tla.md](120-testing-and-tla.md) pass.
- No P0/P1 security findings open.
- Perf budgets met on 3 platforms from clean builds.

## 3. Demo scripts (milestone gates)

Each script is run on a clean machine with a stopwatch and screen recording; failures become issues.

- **D1 (M1):** launch → open repo → quick open → edit 20 chars → undo/redo → save → reopen → diagnostics visible. Target < 60 s total, no mouse after launch.
- **D2 (M2):** symbol rename across 3 files + format + search results + completion. Target < 90 s.
- **D3 (M3):** external `git checkout` changes 5 files → reload/conflict flows → restore session after kill. Target < 60 s.
- **D4 (M4):** install extension from file → grant → decorate → revoke → no crash. Target < 60 s.
- **D5 (M5):** install from DMG/deb → first-run onboarding → open folder → enable update checks → verify manifest/signature. Target < 4 min.

## 4. Staffing and agent roles

| Role | Who | Owns |
|---|---|---|
| Program lead | hmziq | Scope, priorities, approvals |
| Orchestrator | pi / GLM-5.4 max | Task split, reviews, ADR checks, merge queue, changelog |
| Research workers | opencode / muse-ember | Reference mining, web research, API verification |
| Builders | opencode workers (`build-opencode`/muse-ember templates) | One crate or vertical slice per task; tests + benches |
| Reviewers | dedicated read-only agent | Diffs, invariants, perf regressions; no edits |
| Perf owner | rotating builder | Harness truth, budgets, profiling reports |

Rules: workers get one crate or one slice, a written acceptance list, and the relevant PRD section;
orchestrator reviews boundaries (deps, public API, bench) before merge; no worker edits `docs/`
without an ADR link.

### Concrete invocation (usr1)

Templates installed in `~/.config/herdr-core/templates/` on usr1:

- `scode-lead`: `pi --provider zai --model glm-5.4 --thinking max --approve`
- `scode-worker`: `opencode run -m opencode-go/muse-ember-1.1-free --auto`
- `scode-review`: read-only reviewer, same model.

```sh
hc run --on usr1 --bg --name scode-lead scode-lead "M1 plan: ..."
hc run --on usr1 --bg --name t-doc scode-worker "Read research/briefs/T-doc.md; implement scode-doc."
hc run --on usr1 --bg --name r-doc scode-review "Review the scode-doc diff; write research/notes/doc-review.md."
```

All agents report to `t1d2` with `hc send t1d2 "<status>"`. One worker per crate; no nested
subagents. If `muse-ember` is unavailable, substitute the closest opencode-go model and record the
substitution in the task report.

## 5. Critical path

1. NSH Editor integration (S1–S4) → M1.
2. `scode-doc` delta correctness (TLA DocSync) → LSP sync → M2.
3. LSP feature matrix + position conversion → M2.
4. Index/search (fff) memory and watcher stability → M3.
5. Extension host ABI + sandbox → M4.
6. Windows IME + packaging → M5.
7. Perf hardening without feature freeze conflicts → M6.

Slack: 20% per milestone; any slip > 1 week re-plans the next milestone, not the current gate.

## 6. Risk register (top 10)

| # | Risk | Prob | Impact | Owner | Mitigation / trigger |
|---|---|---|---|---|---|
| R1 | Editor delta event absent → LSP sync slow | M | H | lead | Diff fallback; large-file LSP opt-out; upstream PR at M1 |
| R2 | IME/accessibility gaps | M | H | UI owner | S2/S6; native component fallback; upstream issues |
| R3 | Whole-value onChange cost | M | H | perf owner | Echoing controlled + upstream U1(a)/(b); no uncontrolled default |
| R4 | Index memory at 100k+ files | M | M | workspace owner | Caps, LMDB reset, measure at M1 |
| R5 | LSP server instability | H | M | LSP owner | Circuit breaker, restart, mock tests |
| R6 | Scope creep | H | H | lead | Scope doc gate; ADR for exceptions |
| R7 | Windows IME/packaging slip | M | M | platform owner | Start spike at M4; beta may launch macOS+Linux |
| R8 | WASM host perf/complexity | L | M | ext owner | Prototype wasmtime 50.0.4 at M3; S8 gates budgets; fall back to E2 design if needed |
| R9 | Agent code drift | H | M | orchestrator | ADRs, invariants, per-crate benches, review |
| R10 | Perf CI noise | M | M | perf owner | Instruction counts, dedicated runners, medians |
| R11 | fff installs a process-wide SIGSEGV handler and links libgit2 by default | M | M | workspace owner | Feature audit in M1; disable handler/libgit2 or fall back to IgnoreIndex (ADR-0010) |
| R12 | TLA+ invariants were vacuous (send/save/apply) | H | M | lead | Fixed 2026-12-14; mutation-check each invariant, keep the check in CI (120 §3) |
| R13 | tokio to NSH engine handoff drops/reorders results | M | H | LSP owner | Single bounded drain on the engine turn; stale (id, rev) drop test (030 §2) |

## 7. Definition of done (per task)

- PRD line implemented; acceptance test named and passing.
- Unit + property/integration tests where applicable; no new warnings.
- Benchmark or budget check for hot paths; numbers in PR.
- No new dependencies without license/size review; `cargo-deny` clean.
- Docs updated (one fact, one home); changelog entry.
- Orchestrator review: boundaries, error handling, cancellation, stale results.

## 8. Immediate next steps (after approval)

1. Approve ADR-0001/0002/0009/0010/0011/0012. Pin `nsh =0.9.0`; file the upstream NSH issues **first**: (a) `onChange({value, edits})`
   with inserted text (extend `Change` to an `EditorEdit` shape) + echo/ack, (b) composition event
   from `composition_rev`.
2. Run S4 **before** building a diff layer: measure the whole-text copy and the 64-copy buffer at
   1/10/50 MB; if confirmed, the upstream patch is the M1 gate.
3. Scaffold the mixed app (`nsh init`) and the Cargo workspace; add CI skeletons; audit fff features.
4. Implement `scode-doc` + the fixed DocSync (interim whole-text path only if S4 says it is safe).
5. Wire Editor → mirror → mock LSP; then real rust-analyzer.