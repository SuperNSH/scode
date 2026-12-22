# scode extensions — recommendation and owner confirmations (W88)

| | |
|---|---|
| Status | proposed — awaiting owner confirmation on §B (items 54–63; numbering continues `research/notes/OWNER-DECISIONS.md` 1–53) |
| Owner | orchestrator |
| Last updated | 2026-12-21 |
| Depends on | `research/notes/ext-survey/SUMMARY.md`, `research/notes/ext-survey/nshpkg.md`, the nine per-repo notes in `research/notes/ext-survey/` |

## A. Decided (orchestrator; evidence in the survey notes)

### A.1 Architecture — three tiers on nshpkg
| tier | carries | delivered | cost when installed and unused |
|---|---|---|---|
| 1 — extension package | every page, tool, command, keymap, previewer | signed `.nshpkg` (`nsh publish --extension --host <id> --api x.y`), with the app or via its own feed; trial + rollback | bytecode only; `activate` **registers only** — no views, timers, watches, fetches until invoked |
| 2 — native service | the Rust cores adopted below | compiled into the app build (nshpkg cannot carry Rust); lazy sidecar or feature-gated crate | **0 MiB / 0 threads / 0 wakeups**; started on first call, killed on close |
| 3 — sandboxed add-in | third-party logic | mini app (own VM) or wasmtime module inside a tier-1 package (PRD 070 / ADR-0005 E1) | 0 until invoked; fuel + memory caps while running |

No home-grown TSX plugin loader. Host internals are composed from the survey: VeloFiles process supervision + trust receipts, darkline capability algebra + runner lifecycle, OwlCommander bridge/transport, nshpkg signing. **MIT/Apache-2.0 code only.**

### A.2 What gets built, in order
| batch | item | source (verdict) | idle | in use (quoted or assumed) | effort |
|---|---|---|---|---|---|
| **W89** | `scode-ext` host: `extensions.{api,roots}` in `nsh.json`, the `activate(api)` object (the W29 UI contract: commands, slots, workspace through the shared document, `services.connect(...)`), native-service supervision (Linux backend: PDEATHSIG + rlimits), capability algebra | nshpkg docs; VeloFiles `plugin-process`, `trust.rs`; darkline `crates/plugins`; OwlCommander `Bridge` | 0 | < 1 MiB (assumed) | M |
| **W90** | 1. **Git viewer** (branches, MRs, pipelines, many repos) | gitublo core — ADOPT + ADAPT | 0 | ~20–30 MiB for 150 repos (assumed; its README: 68 MB whole app, ~2 s scan) | M |
| | 2. **PDF viewer** — view, search, select; PDF → Markdown export (agent context) | darkline `reader-core` + hayro limits — ADAPT | 0 | 70–120 MiB (page bitmap 1.85 MiB @ 100 % / 7.39 MiB @ 200 %, verified formula; caps tiles 48 / lists 64 / glyph 8 / index 32 MiB) | M |
| | 3. **Vim mode** (opt-in, default off) | nsvim `editor-core` — ADAPT | 0 | KiB; no threads, no I/O on the key path (test-enforced) | M |
| **W91** | 4. **ACP agents panel** (Claude Code, Codex, Gemini, opencode over stdio) | lane wire framing + TLA+ — ADOPT; permission/elicitation core, turn runtime, session negotiation — ADAPT (cut its warm pool: 6 parked agents ≈ 240–900 MiB) | 0 | the user's own agent process | M–L |
| | 5. Image preview (bounded policy + 64 KiB header guard), archive browsing (ZIP reader ~300 lines) | OwlCommander, comonad — ADAPT | 0 | ≤ 60 MiB transient / < 1 MiB | S |
| later | annotations for agents (comonad), smart rules (VeloFiles `smart-rules-core` — ADOPT), MCP host core (darkline — ADAPT after security review), cloud drives (OwlCommander System32 providers) | | 0 | per note | S–M |
| deferred | OCR (120–140 MiB transient per 300 dpi page, every core by default → 200 dpi / 2 threads / lazy on first scanned page, or never) | darkline `reader-ocr` | 0 | over budget as shipped | M |
| only if wanted | DB client (SQLite first) | datum is **unlicensed** — design only, we write it | 0 | child only when connected | L |
| never | any TSX UI stitched into the IDE; giallo highlighting (94 MiB, EUPL-1.2); `unrar-rs` (terms unverified); Psychoscript (license unverified); every upstream poll loop; every cache that outlives its feature | all | — | — | — |

### A.3 Why this order
Git viewer first: the only candidate with upstream measurements and the broadest daily use. PDF second: a capability nobody else in the survey has, measured, and its Markdown export feeds the agent features later. Vim mode third: the single gap in scode's core at KiB cost. ACP after the core is stable because it adds the user's agent processes and a permission surface.

## B. Owner confirmations (items 54–63)
| # | decision | recommendation | blocks |
|---|---|---|---|
| 54 | App id and extension trust roots for nshpkg (`extensions.roots`); **who holds the offline root key**; may third parties ever sign extensions? | only scode-signed extensions for now; the owner holds the root | **yes — W89** |
| 55 | OTA for scode's own TSX (`nsh/updater`, first-start rollback) — store policies differ per platform | yes on Linux and manual installs; decide per store later | no |
| 56 | May scode's own signed extensions edit documents without a prompt, or is per-extension consent required (VeloFiles trust model)? | our own: yes; consent prompts only for write access by third-party add-ins | no |
| 57 | ACP agents panel: in scope, and which agents? | after batch 1; Claude Code, Codex, Gemini, opencode | no |
| 58 | Vim mode: wanted at all? | yes, opt-in, default off | no |
| 59 | PDF v1 scope: view/search/select + Markdown export only, or also OCR / signatures / forms? | view/search/select + export; the rest later | no |
| 60 | DB client in the IDE at all? (we write it; L effort; SQLite first) | not now | no |
| 61 | Tier 3 (third-party code) at MVP or after? | after | no |
| 62 | Budgets as the gate: idle 0 MiB / 0 wakeups; in use ≤ 150 MiB and ≤ 10 % of one core; released on close within 1 s | confirm or change the numbers | **yes — W89** |
| 63 | Platforms for batch 1: Linux only (the dev box), or the Windows backend (Job Object) in parallel? | Linux first, Windows immediately after | no |

Items 54 and 62 are the only ones that block the start of W89; the rest can be answered while the host is built.

## C. Measurement plan (every wave ends with it)
| item | method |
|---|---|
| tier-1 extension, installed and unused | app RSS delta before/after install with the feature closed; context-switch delta over 60 s |
| tier-2 service, idle | no process in `pgrep -f scode-<service>`; no thread in `/proc/<pid>/task`; 0 wakeups |
| tier-2 service, in use | `VmHWM` of the sidecar; `perf stat -e task-clock` over a scripted action |
| released on close | closed → open → closed RSS trace, back to idle within 1 s |
| tier-3 add-in | sandbox limits enforced by the runtime; probe with a runaway add-in |
