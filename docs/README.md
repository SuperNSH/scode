# SuperCode (scode) — Master PRD

| | |
|---|---|
| Status | Draft v0.2 — revised after NSH research (built-in `nsh/base` Editor found) |
| Owner | hmziq (product), pi/GLM-5.4 orchestrator (execution), opencode workers (research) |
| Last updated | 2026-12-14 |
| Repo | `SuperNSH/scode` (`scode.fyi`) |
| Phase | **PRD only. No implementation code until this document set is approved.** |
| Target | Desktop IDE, macOS first (Apple silicon), Linux x86_64 second, Windows third |

This file is the **single entry point**. Every other document is a chapter linked from §15.
If a fact lives in two places, this index points at the owner; chapters own their facts.

---

## 1. One paragraph

SuperCode is a dead-simple, dead-fast desktop IDE for people who open a folder and start typing.
The workbench is TSX on [Native Shell](https://nsh.dev) (NSH); the editor surface is NSH's own Rust
`Editor` (rope buffer, multi-caret, IME, folding, find); everything the editor must talk to —
workspace, file watching, search, LSP, extensions — is a standalone Rust crate with its own
benchmark. No Electron, no browser engine, no telemetry, and a performance contract tested in CI.

## 2. Why this exists

- **Editors got heavy.** In [RSCode](https://github.com/rokartur/rscode)'s benchmark (VS Code 1.150
  ported to Rust/GPUI; 21,627-file workspace): VS Code 1.10 s to a window, 12.6 s to "ready",
  1,153 MiB footprint; RSCode 0.83 s / 1.9 s / 199 MiB; Zed 1.07 s / 2.7 s / 326 MiB. RSCode's
  internal budget table lists 0.66 s window, 2.89 s ready, 228 MiB peak — lower on window only;
  higher on ready/peak than its measured run. Caveat: RSCode
  measured its own product against competitors; treat the numbers as directional until we reproduce
  them (research B, D8). The gap is architecture, not micro-optimization.
- **Native UI frameworks are now good enough.** NSH renders native views on AppKit/GTK/Win32, runs
  TSX on QuickJS, and ships a Rust `Editor` component with a rope buffer, multi-caret, folding,
  soft wrap, find/replace and LSP hooks. We do not have to invent a text engine to get started.
- **Structural tooling matured.** tree-sitter made incremental parsing cheap; ast-grep (MIT)
  provides structural search/rewrite as a library. Its tree-sitter Rust fork targets batch analysis,
  not editor incremental reuse (research B §2.2) — so it informs search, not the editor's parser.
- **AI agents changed editing workloads.** Huge diffs, 100k-line files and background edits are
  normal. Buffers, undo, search and LSP sync must stay interactive under change storms.

## 3. Product thesis — five bets

| # | Bet | Consequence if wrong |
|---|---|---|
| B1 | **NSH's native views + built-in `Editor` are enough for an IDE.** We wrap and extend the Rust Editor (languages, highlighters, diagnostics, decorations, LSP events) instead of building a text engine. | Fork/own the editor surface (`nativeComponent` or a Rust-authored NSH component); cost ~2× and a second input/IME path. |
| B2 | **Rust cores behind a thin FFI boundary beat a monolith.** Workspace, LSP, search, syntax, extensions are pure crates, benchmarked alone, never importing NSH. | Boundary overhead; mitigated by coarse calls (pages, batches), never a call per keystroke. |
| B3 | **tree-sitter + LSP + a great workspace layer covers 90% of "IDE" for 10% of VS Code's surface.** | Feature envy pulls in DAP, Git UI, notebooks; the scope doc is the gate. |
| B4 | **Extensions must be sandboxed, versioned and small.** WASM/WASI first; VS Code API compatibility is a later compatibility layer, not the foundation. | Extension ecosystem starts small; accepted for v1. |
| B5 | **Performance is a product feature with a contract.** Every budget has a benchmark, a threshold, and a CI gate. | "Fast" becomes marketing; we lose the only differentiator. |

## 4. Goals and non-goals

### Goals (ordered)
- **G1 Speed to first keystroke.** Cold start ≤ 300 ms to interactive on a 2020-class laptop; warm ≤ 150 ms.
- **G2 Typing latency.** p95 ≤ 16 ms keystroke→paint, p99 ≤ 33 ms at 10k lines with syntax + LSP diagnostics on.
- **G3 Large files.** 10 MB opens to first screen ≤ 150 ms; 100 MB in read-only mode ≤ 1.5 s; no OOM.
- **G4 Low footprint.** p95 ≤ 120 MB RSS idle (hard fail 150 MB); ≤ 400 MB with a 10k-file workspace, one file and LSP (100 §2). The 10 MB file + 50k-file case is the nightly RSS scenario in [benchmarks/README.md](../benchmarks/README.md) §4 (no release row yet).
- **G5 Real IDE.** LSP (diagnostics, completion, hover, go-to, references, rename, format, code actions), workspace search, tree-sitter highlighting, multi-cursor, undo/redo, command palette.
- **G6 Extensible without risk.** Capability-sandboxed extensions, crash isolation, signed packages, versioned host API.
- **G7 Boring to operate.** No telemetry, offline-first, deterministic builds, one app bundle per platform.

### Non-goals (v1)
- VS Code extension compatibility (research spike at M5, not promised).
- Debugger/DAP, notebooks, remote development, terminal, Git UI, collaboration/CRDT, AI chat.
- Mobile-first editing; NSH targets mobile, but v1 UI is desktop.
- Plugin marketplace hosting; v1 installs from local files, Git URLs and a static index.
- Windows ARM, Linux ARM, web as a product target (web is a test/demo surface only).

## 5. Users and jobs

| Persona | Context | Job to be done | What wins |
|---|---|---|---|
| **P1 The solo builder** | 8–16 GB laptop, 10–100k-file repos, switches projects hourly | "Open, find, edit, run LSP, get out." | Startup, memory, no jank, predictable keys. |
| **P2 The agent operator** | Drives coding agents, reviews large diffs, many files changing on disk | "See what changed, jump in, fix, hand back." | Reload-on-change, huge-file handling, structural search, fast navigation. |
| **P3 The polyglot** | 4–6 languages per repo, several LSP servers | "One editor, correct language behavior, no per-language setup." | Grammar/LSP registry, graceful degradation, per-language settings. |

Primary persona for prioritization: **P1**, then **P2**.

## 6. MVP at a glance

| Area | In MVP (P0) | Deferred |
|---|---|---|
| Shell | Window, tabs, explorer, status bar, command palette, settings, recent workspaces | Split panes (P1), minimap, zen mode |
| Editing | NSH Editor: insert/delete, selection, multi-caret, undo/redo, find/replace, go-to-line, auto-indent, comment toggle, clipboard, IME | Folding (P1), Vim mode, macros, soft wrap (Editor supports it; off by default) |
| Syntax | 6 language packs (TS/TSX, Rust, Python, JSON, Markdown, Go) via tree-sitter highlighters registered with NSH; bracket data | Fold/indent data (P1), semantic tokens UI, injection beyond Markdown/TSX |
| LSP | Diagnostics, completion, hover, definition, references, rename, format, code actions; 3 recipes (rust-analyzer, typescript-language-server, pyright) | Signature help, inlay hints, call hierarchy |
| Search | In-file find (Editor built-in), workspace literal/regex via `grep-searcher`/`grep-regex`, quick open via the `fff-search` index | Structural (ast-grep) search UI — engine shipped, UI P1 |
| Files | Open folder/file, create/rename/delete, external-change reload, atomic save, encoding/EOL detection | Remote FS, virtual FS |
| Extensions | Declarative (themes/keybindings/snippets) P0; WASM host + API v1 at M4; commands, status bar, decorations, config, read-only access | JS/Node host, VS Code API, UI extensions |
| Platforms | macOS arm64, Linux x86_64 (X11 + Wayland) | Windows x64 (P1, M5), mobile, web product, ARM Linux/Windows |
| Quality | Headless UI tests, TLA+ for save/LSP/ext RPC/delta sync, perf gates | Fuzzing at scale (starts M2) |

Detailed acceptance criteria: [010-product-scope.md](prd/010-product-scope.md).

## 7. Performance contract (headline)

All numbers below are **targets**, not measurements; `benchmarks/results/` does not exist yet. Vendor
numbers in §2 are labelled as vendor and are not our budgets.

| Metric | Target (p95) | Measured by | Gate |
|---|---|---|---|
| Cold start → interactive | ≤ 300 ms p95 | `hyperfine` + marker event | 10% regression blocks release |
| Warm start → interactive | ≤ 150 ms | same | same |
| Keystroke → paint, 10k lines | ≤ 16 ms (p99 ≤ 33 ms) | frame trace + injected events | 5% regression blocks merge |
| Scroll frame, 120 Hz display | ≤ 8 ms | trace | 5% |
| Open 10 MB file → first screen | ≤ 150 ms | harness | 10% |
| Open 100 MB file (read-only) | ≤ 1.5 s | harness | 10% |
| Idle RSS (no file) | ≤ 120 MB | `smem`/Activity Monitor | 10% |
| Idle CPU | 0.0% of a core after 5 s | sampler | hard fail > 0.1% (100 §2) |
| LSP completion render | ≤ 80 ms after server result | trace | 10% |
| Workspace search first results | ≤ 1.5 s on 100k files | harness | 10% |

Definitions, methodology, datasets and the full budget table: [100-performance.md](prd/100-performance.md).

## 8. Architecture in one page

```mermaid
flowchart LR
  subgraph UI["NSH app (TSX on QuickJS)"]
    WB[Workbench TSX\ntabs · explorer · palette · status]
    ED["nsh/base Editor (Rust)\nrope · multi-caret · IME · fold · find"]
  end
  subgraph NATIVE["ext/scode-native (nshm, thin)"]
    API[Typed TSX API\ncommands · docs · queries · events]
  end
  subgraph CORE["Pure Rust crates (no NSH)"]
    DOC[scode-doc\nshadow doc · UTF-16 · diff]
    SYN[scode-syntax\ntree-sitter highlighters]
    SRCH[scode-search\nworkspace · ast-grep]
    LSP[scode-lsp\nclient · routing]
    WS[scode-workspace\nfs · watch · config · index]
    EXT[scode-ext\nwasm host · ABI]
    PROTO[scode-proto\nids · ranges · deltas]
  end
  subgraph OUT["Child processes"]
    LS1[rust-analyzer]
    LS2[tsserver bridge]
    EXTHOST[extension host\n(phase M4)]
  end
  WB --> API
  ED --> API
  API --> DOC & SYN & SRCH & LSP & WS & EXT
  LSP <--> LS1 & LS2
  EXT <--> EXTHOST
  DOC & SYN & SRCH --> PROTO
```

Invariants (full list in [030-architecture.md](prd/030-architecture.md)):
1. The editor buffer is owned by NSH's `Editor`; `scode-doc` mirrors it for LSP/search/save and never becomes a second source of truth.
2. Only `ext/scode-native` may depend on `nsh-core`/`nsh-base`; core crates never do.
3. The UI thread never blocks: every core call is either <1 ms (viewport query, command dispatch) or asynchronous with cancellation.
4. Every asynchronous result is tagged with document revision (or an NSH request id) and stale results are dropped, never painted.
5. Crash isolation: LSP servers and the extension host are child processes; a crash never takes the editor down.

## 9. LSP and extensions stance

- **LSP is the first extension mechanism.** The client is a pure Rust crate; servers are child processes. The TSX side wires NSH Editor events (completion request, definition request, hover, code action) to the Rust client and feeds results back through `EditorRef.presentCompletions`, `presentDefinitionLink`, `edit()`, diagnostics and decorations.
- **WASM is the first third-party runtime.** wasmtime + WASI preview 2, capability manifests, fuel/epoch limits, no ambient filesystem or network by default.
- **VS Code compatibility is not a v1 goal.** RSCode proves it is possible; it costs a second product's surface. The host API is designed so a compatibility adapter can exist later.
- **On-demand viewers, native services, and extensions follow the five-class architecture (C0–C4) in [ARCHITECTURE-EXTENSIONS.md](ARCHITECTURE-EXTENSIONS.md)** — built-in viewers + `<RasterView>` (`ImageSrc::rgba`), disposable FD-sandboxed C3 services, and M4 C4 WASM. `.nshpkg` is strictly an optional first-party delivery channel (full VM trust), never a third-party sandbox.

Details: [ARCHITECTURE-EXTENSIONS.md](ARCHITECTURE-EXTENSIONS.md), [060-lsp.md](prd/060-lsp.md), [070-extensions.md](prd/070-extensions.md).

## 10. NSH implementation stance

- **App shape:** `nsh.json` mixed app; TSX in `src/`; one nshm crate in `ext/scode-native` exposing typed modules/classes to TSX; pure cores in `crates/` (Cargo workspace members, consumable outside NSH).
- **Editor surface:** NSH's built-in `nsh/base` `Editor` (Rust; rope; multi-caret; native input/IME; folding; find; diagnostics/decorations; completion/definition/hover/code-action events; UTF-16 positions). We register languages/highlighters, feed LSP results, and style parts. We do **not** fork it in v1.
- **Two known gaps drive upstream work:**
  1. **No edit-delta event.** `onChange` delivers the whole value, which makes incremental LSP sync expensive on large files. Ask: `onChange({ value, edits })` or `onEdit`. Fallback: diff old/new in Rust (`scode-doc`, imara-diff) and full-sync LSP above a size threshold until upstream lands.
  2. **Composition is internal; no app-facing event.** The Editor tracks `composition_rev` and
     renders composition in place, but `EditorRef` has no `onCompositionChange`/`commitComposition`.
     Ask: expose the existing state as an event. Fallback: rely on native in-row composition; IME
     correctness tests remain a release gate.
- **Backends:** chosen per OS after S1/S4 (ADR-0009). GPUI Fast is the leading candidate on Linux/Windows (2.5–3× lower CPU at high update rates); AppKit remains the macOS candidate for text/IME. Never assume native.
- **No canvas editor.** NSH's canvas has no paragraph layout/hit-testing; a Skia ParagraphBuilder API is not exposed (research verified). Canvas remains for minimaps/overlays only.

Spike plan and exit criteria: [080-ui-nsh.md](prd/080-ui-nsh.md).

## 11. TLA+ stance

Specs are written **before** the concurrency-critical code: document mirror/sync, save + external watch, LSP request lifecycle, extension RPC. Each `.tla` has a `.cfg`, invariants, and a traceability table mapping actions to Rust functions and property tests. TLC runs on PRs that touch a spec; nightly runs at larger bounds.

All four specs (`DocSync`, `SaveWatch`, `LspSync`, `ExtRpc`) pass TLC at the documented bounds
as of this draft; CI wiring is an M1 task.

Workflow, templates and the index: [120-testing-and-tla.md](prd/120-testing-and-tla.md), [`specs/tla/README.md`](../specs/tla/README.md).

## 12. Milestones

| M | Name | Exit criteria | Est. agent-weeks |
|---|---|---|---|
| **M0** | Research + PRD | This doc set approved; references mined; spikes scoped; benchmarks defined | done when merged |
| **M1** | Thin vertical slice | NSH app opens a folder, Editor types, language highlighter registered, save/reload, LSP diagnostics, command palette, perf harness runs | 4–6 |
| **M2** | IDE core | Completion/hover/definition/rename/format/code actions, workspace search, 6 language packs, incremental sync working, TLA+ Save/LspSync green | 6–8 |
| **M3** | Workspace hardening | External change reload, 100 MB mode, encoding/EOL, settings, session restore, crash recovery, perf gates in CI | 4–6 |
| **M4** | Extensions | WASM host, API v1, manifest/permissions, signed packages, example extension, ExtRpc TLA+ green | 6–8 |
| **M5** | Beta | Windows, accessibility pass, installers/updates, docs site, VS Code-compat spike report | 6–10 |
| **M6** | 1.0 | Perf contract met on 3 platforms, 30-day dogfood, security review, signed releases | 4–6 |

Roadmap detail, demos and staffing: [130-roadmap.md](prd/130-roadmap.md).

## 13. Top risks

| Risk | Likelihood | Impact | Mitigation |
|---|---|---|---|
| Editor delta event never lands; full-sync LSP too slow at scale | Medium | High | Diff fallback in Rust; large-file LSP opt-out; upstream PR early |
| NSH API is not frozen (`nsh-compat` has no recorded release); 0.9.x may move | Medium | High | Pin exact `nsh`/`nsh-base`/`nsh.lock`; vendor a patch when U1/U5 must land; re-audit on upgrade |
| NSH Editor IME/accessibility gaps on Linux/Windows | Medium | High | S2/S6 spikes; upstream issues with repros; native fallback component pre-scoped |
| Whole-value `onChange` boundary cost at 200k lines | Medium | High | Echoing controlled is default; upstream U1(a)/(b) or vendored stop-gap; S4 measures 1/10 MB |
| FFI boundary chattiness | Medium | Medium | Coarse API, batching, paging; benchmark boundary explicitly |
| Scope creep toward VS Code parity | High | High | This scope doc is the gate; anything not P0 is an ADR |
| tree-sitter grammar ABI churn | Medium | Low | Pin grammar versions; language packs; plain-text fallback |
| LSP servers are slow/unstable | High | Medium | Timeouts, restart backoff, circuit breaker, stale-result drops |
| WASM host performance | Low | Medium | Fuel budgets, pooled instances, benchmark before M4 |
| Agent-generated code drift | High | Medium | ADRs + TLA+ + per-crate benches; orchestrator reviews boundaries |

## 14. Decision register

| ADR | Decision | Status |
|---|---|---|
| [0001](adr/0001-editor-substrate.md) | Use NSH's Rust `nsh/base` Editor as the buffer/surface; `scode-doc` mirrors it; no fork in v1 | Proposed |
| [0002](adr/0002-editor-delta-contract.md) | Request an edit-delta event upstream; diff fallback + size thresholds until it lands | Proposed |
| [0003](adr/0003-rust-tsx-split.md) | UI in TSX; all cores pure Rust; thin nshm boundary; no NSH types in cores | Accepted |
| [0004](adr/0004-lsp.md) | In-process LSP client crate; servers as child processes over stdio | Accepted |
| [0005](adr/0005-extension-runtime.md) | wasmtime + WASI p2 first; no VS Code API before M5 | Proposed |
| [0006](adr/0006-process-model.md) | Single process MVP; extension host process at M4 | Proposed |
| [0007](adr/0007-tree-sitter-packaging.md) | Statically linked grammar packs; dynamic user grammars P2 | Proposed |
| [0008](adr/0008-state-storage.md) | JSON state + SQLite only when an index/history needs it | Proposed |
| [0009](adr/0009-desktop-backend.md) | Backend chosen per OS by S1/S4; GPUI Fast leading on Linux/Windows, AppKit candidate on macOS | Proposed |
| [0010](adr/0010-file-index.md) | Quick-open index on `fff-search` (MIT); search is `grep-searcher`, not fff-grep | Proposed |
| [0011](adr/0011-rust-core-crates.md) | ropey + imara-diff mirror, static tree-sitter 0.28, grep-searcher; nucleo-matcher M2 | Proposed |
| [0012](adr/0012-ecosystem-dependencies.md) | Pin NSH, depend rust-i18n, gpui-fast indirect; longbridge reference; skia/webgpu deferred | Proposed |
| [0013](adr/0013-shared-editor-document.md) | One document: shared `EditorDocument` in a pinned nsh-base fork, native `EditBatch` deltas, snapshots not copies; CPU over RAM | Accepted (owner, 2026-12-16) |
| [ARCH-EXT](ARCHITECTURE-EXTENSIONS.md) | Canonical five-class (C0–C4) on-demand viewers, binary RGBA `<RasterView>`, disposable FD-sandboxed services, and extension architecture (closes items 54–71) | Accepted (owner, 2026-12-22) |

## 15. Documentation map

| Doc | Purpose | Status |
|---|---|---|
| [START-HERE.md](START-HERE.md) | Agent onboarding, approval gate, read order, environment | Ready |
| [ARCHITECTURE-EXTENSIONS.md](ARCHITECTURE-EXTENSIONS.md) | **Canonical** architecture for on-demand viewers, services, pixel transport, budgets & W89+ roadmap | Accepted |
| [../tasks/M1.md](../tasks/M1.md) | M1 tasks with scope, acceptance, dependencies | Draft |
| [010-product-scope.md](prd/010-product-scope.md) | Personas, P0/P1/P2 features, acceptance criteria, exclusions | Draft |
| [020-ux-spec.md](prd/020-ux-spec.md) | Layout, flows, keymap, palette, focus, errors, performance-feel rules | Draft |
| [030-architecture.md](prd/030-architecture.md) | Processes, threads, crates, data flow, invariants, error model | Draft |
| [040-editor-substrate.md](prd/040-editor-substrate.md) | NSH Editor capabilities, gaps, integration contract, IME, large files | Draft |
| [050-syntax-intel.md](prd/050-syntax-intel.md) | tree-sitter highlighters, language packs, ast-grep, outline | Draft |
| [060-lsp.md](prd/060-lsp.md) | Client lifecycle, sync, Editor event mapping, multi-server, budgets | Draft |
| [070-extensions.md](prd/070-extensions.md) | WASM host, API v1, capabilities, packaging, compat path | Draft |
| [080-ui-nsh.md](prd/080-ui-nsh.md) | NSH app structure, TSX components, Editor integration, spike plan | Draft |
| [090-workspace-io.md](prd/090-workspace-io.md) | FS, watcher, save/conflict, encoding, search, settings, session | Draft |
| [100-performance.md](prd/100-performance.md) | Budgets, harness, datasets, profiling, CI gates | Draft |
| [110-security.md](prd/110-security.md) | Trust model, sandbox, supply chain, updates, disclosure | Draft |
| [120-testing-and-tla.md](prd/120-testing-and-tla.md) | Test pyramid, TLA+ workflow, traceability, CI matrix | Draft |
| [130-roadmap.md](prd/130-roadmap.md) | Milestones, demos, staffing, risk register | Draft |
| [140-release.md](prd/140-release.md) | Channels, signing, updates, rollback, crash reporting, SBOM | Draft |
| [project-structure.md](project-structure.md) | Target repo tree, crate graph, dependency rules, commands | Draft |
| [../benchmarks/README.md](../benchmarks/README.md) | Benchmark harness, scenarios, metrics schema | Draft |
| [../specs/tla/README.md](../specs/tla/README.md) | TLA+ modules, how to run, CI | Draft |
| [../research/README.md](../research/README.md) | Prior art + web research inputs | In progress |

## 16. Glossary

- **NSH / nshm** — Native Shell app framework; nshm = a crate kind installable with `nsh add`. Its JS-facing exports are components, modules and classes; "module" is not a synonym for nshm.
- **Editor** — `nsh/base`'s Rust code editor component (rope, multi-caret, IME, folding, find, LSP hooks).
- **Shadow document** — `scode-doc`'s mirror of the Editor's text, used for diffing, LSP sync, search and save; never authoritative.
- **Revision** — monotonic version of the shadow document; every async result is tagged and dropped if stale.
- **Transaction** — one NSH Editor edit (user, LSP, extension) or a mirrored batch; undo is the Editor's.
- **Display map** — NSH Editor's buffer→visual mapping (tabs, folds, wrap); we do not reimplement it.
- **Language pack** — tree-sitter grammar + queries + LSP recipe, versioned together.
- **Capability** — a permission granted to an extension by manifest + user consent.
- **P0/P1/P2** — must ship in MVP / next / later.

## 17. Research inputs

- Reference checkouts (on usr1, gitignored): 30+ shallow clones; see
  [reference-inventory.md](../research/reference-inventory.md) (NSH, gpui-fast/kit, SuperNSH modules,
  ropey/crop/xi/helix/nucleo, tree-sitter, rust-analyzer, async-lsp/lsp-types/tower-lsp, wasmtime,
  extism, salsa, ripgrep/memchr/regex, fff, rscode/lapce/vscode/zed/ast-grep).
- [reference-mining.md](../research/reference-mining.md) — architecture and borrow list with file paths.
- [web-research.md](../research/web-research.md) — external evidence, numbers, disagreements.
- [nsh-integration.md](../research/nsh-integration.md) — verified NSH capabilities, Editor discovery, gaps.
- [nsh-ecosystem-audit.md](../research/nsh-ecosystem-audit.md) — full NSH repo, perf bench, GPUI, components.
- [rust-core-audit.md](../research/rust-core-audit.md) — rope/diff/syntax/fuzzy crates.
- [rust-runtime-audit.md](../research/rust-runtime-audit.md) — LSP, wasmtime/extism, salsa.
- [rust-search-audit.md](../research/rust-search-audit.md) — grep/ignore/regex/nucleo and harnesses.
- [dependency-pin-check.md](../research/dependency-pin-check.md) — crates.io verification of every pin.
- [fff-analysis.md](../research/fff-analysis.md) — file index assessment (MIT).
- [synthesis.md](../research/synthesis.md) / [rust-synthesis.md](../research/rust-synthesis.md) —
  orchestrator decision matrices; [final-check.md](../research/final-check.md) and
  [verification-pass.md](../research/verification-pass.md) — adversarial re-checks.
