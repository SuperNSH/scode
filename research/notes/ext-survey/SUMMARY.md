# Extension-source survey — seven NSH apps, what scode takes and how it stays lean

| | |
|---|---|
| Status | complete (static survey; every memory/CPU figure is **assumed** unless quoted) |
| Owner | orchestrator (W88, one agent per repo) |
| Last updated | 2026-12-21 |
| Depends on | `research/notes/ext-survey/{VeloFiles,gitublo,comonad,lane,nsvim,OwlCommander,datum}.md` |

## 1. What the seven are
All are **NSH apps on scode's exact stack** (TSX on NSH, Rust core behind an `ext/` bridge), so their cores are adoptable with low friction. 162 candidate rows were graded.

| repo | what it is | license | core shape | verdicts (adopt/adapt/idea/skip) |
|---|---|---|---|---|
| VeloFiles | Windows file manager with a plug-in marketplace and preview extensions | MIT | 9 core crates; plug-in host (QuickJS scripts + native sidecars) | 5 / 9 / 8 / 5 |
| gitublo | 146-repo git/branch/MR/pipeline dashboard | Apache-2.0 OR MIT | gix 0.91 in-process + `git` CLI subprocess; notify watcher, no polling | 6 / 9 / 5 / 2 |
| comonad | reading-first code browser with agent annotations | MIT | one nshm module; tree-sitter 22 grammars; `git` CLI; MCP annotation server | 1 / 5 / 7 / 3 |
| lane | visual design IDE with an ACP agent client | Apache-2.0 | runtime-free ACP v1 client over stdio; TLA+ specs | 2 / 9 / 8 / 3 |
| nsvim | Vim on NSH (**no Neovim process**; a from-scratch Rust keymap) | MIT | `editor-core`: no threads, no I/O on the key path, 204 tests | 0 / 4 / 15 / 10 |
| OwlCommander | Windows file manager (+ Android) | MIT | zero-dep engine; bridge with relay; WIC previews; ZIP reader | 0 / 5 / 10 / 6 |
| datum | DB client (PostgreSQL/MySQL/SQLite/Redis) | **none** | in-process drivers | 0 / 0 / 19 / 8 — ideas only, no code reuse |

## 2. The model this gives us: `scode-ext` (the part that keeps the IDE lean)
Three repos converge on one architecture; together they are the design.

| piece | source (verified paths in the notes) | why it is the right default |
|---|---|---|
| **Manifest + permissions** | VeloFiles `plugins/*/plugin.json`: 7-entry permission allowlist, `sandbox`, `workerProtocol`, `contributes.{previewers,actions,settings,virtualFolders}` | a feature declares what it may touch; the host refuses the rest |
| **Process supervision** | VeloFiles `ext/plugin-process` (1.2 k LOC): pool, reaper thread that **exits when the pool empties**, never-replay rule, Job Object limits, fault tests; lane `acp_process.rs` (process-group kill, signal-safe teardown, stderr drainer) | "0 MiB until used, released after close, bounded" is already written down and tested |
| **Transport** | OwlCommander `Bridge` + relay (NDJSON; panics become same-id error responses; same contract in-process or sidecar) + VeloFiles `framed-v1` (request ≤ 32 MiB, reply caps per kind, idle TTL 30 s, retire after 256 uses) | every call is answered, bounded, and identical whether the code runs in a child or behind a feature flag |
| **Preview contract: the extension ships no UI** | VeloFiles `file-preview-pack` (`PreviewMode` union: image or mesh3d = JSON header + bytes; host validates `vertexByteLen % 36 == 0`; host owns `Markdown/Code/Table/Pdf/Model3d` components) | the owner's rule, already proven: extensions return **data**, the IDE renders |
| **Zero-idle discipline** | gitublo `core/src/watch.rs` (notify watcher, 300 ms debounce / 2 s max, one project per burst; the only timers are 1 s `recv_timeout` loops); datum connection-lost policy (no heartbeat, wake-only ping, user-only reconnect) | no polling anywhere: watches while open, nothing while closed |
| **Trust** | VeloFiles `trust.rs` + approval receipts (tamper-after-consent, namespace binding, ~1.3 k LOC) | completes 070 §7 for extensions the way W68 did for settings |

**Rule for every extension:** not started until the user opens it (or a file of its type); **no thread, timer or watch at idle**; torn down on close (process exit or feature-gated instance drop); memory caps per extension kind; fallback = shrink caps → lazy decode → drop the feature.

Budgets (method: RSS delta closed → open → closed with `/proc/<pid>/status` VmHWM; CPU with `perf stat -e task-clock` on a scripted action; wakeups via voluntary-context-switch delta; `strace -c` for syscall floor): **idle 0 MiB / 0 % / 0 wakeups**; **in use ≤ 150 MiB and ≤ 10 % of one core while idle-open**. Bundle size is not a constraint (owner).

Linux/macOS gap: VeloFiles' OS isolation (Job Object / AppContainer) is Windows-only; `plugin-process` needs a prctl(PDEATHSIG)+rlimit/cgroup backend on Linux — **not in any repo, must be written**.

## 3. Ranked matrix — what to build, from where
Idle/in-use are **assumed** unless a path is quoted. Effort S (< 1 week) / M (1–3 weeks) / L (> 3 weeks).

| # | feature | kind | source | idle | in use | effort | verdict |
|---|---|---|---|---|---|---|---|
| 1 | **Extension host + manifest + trust** (`scode-ext` crate) | CORE-CRATE (in-process, feature-gated) | VeloFiles `plugin-process`, `trust.rs`, usage registry; OwlCommander `Bridge` | 0 | < 1 MiB host | M | **ADOPT** |
| 2 | **Git viewer / multi-repo dashboard** (branches, MRs, pipelines, 146 repos) | EXTENSION-PROCESS | gitublo `load_project_with` + discover + read-only runner; pure parsers (~700 tested lines, zero deps); `BigFile`; watcher | 0 | ~20–30 MiB for 150 repos (its README: 68 MB whole app, ~2 s scan) | M | **ADOPT + ADAPT** |
| 3 | **Vim mode** (counts, operators, text objects, dot, macros, marks, registers, `:s///c`, 51 Ex commands) | CORE-CRATE (pure, 0 threads, no I/O) | nsvim `crates/editor-core` (204 tests) + its regex + tree-sitter objects/motions (23 languages) | 0 | KiB | M | **ADAPT** |
| 4 | **ACP agents panel** (Claude Code / Codex / Gemini CLIs over stdio) | CORE-CRATE + EXTENSION-PROCESS | lane `acp_wire.rs` (~390 lines, serde only, schema-pinned test) **ADOPT**; TLA+ specs (10 invariants) **ADOPT**; permission/elicitation core, turn runtime, session negotiation **ADAPT** | 0 (cut its warm pool: 6 parked agents ≈ 240–900 MiB) | the user's own agent process | M–L | **ADOPT + ADAPT** |
| 5 | **Image preview** (bounded policy, header guard) | EXTENSION-PROCESS | OwlCommander WIC-style caps (inline ≤ 6 MiB, 2048 px, transient ≤ 60 MiB); comonad image header guard (64 KiB read prevents a 400 MB decode) | 0 | ≤ 60 MiB transient, released with the response | S–M | **ADAPT** |
| 6 | **Archive browsing** (ZIP listing/extract) | EXTENSION-PROCESS | OwlCommander ZIP reader (~300 lines, zip-slip-safe, bounded reads); VeloFiles sidecar for more formats — **flag: verify `unrar-rs`/UnRAR terms before linking** | 0 | < 1 MiB per listing + bounded entry | S | **ADAPT** |
| 7 | **Review annotations for agents** (comments that survive the agent's edits; quote + context re-anchoring; Markdown export) | CORE-CRATE + MCP sidecar | comonad annotation store (~1.3 k LOC) + MCP annotation server (5 tools) | 0 | < 2 MiB + ~3 MiB sidecar while an agent asks | M | **ADOPT (server) + ADAPT (store)** |
| 8 | **Saved searches / smart rules** (pure-Rust saved-search engine with caps, cancel, paging) | CORE-CRATE | VeloFiles `smart-rules-core` (1.5 k LOC, zero OS/nsh deps) | 0 | ≤ 5 MiB | S | **ADOPT** |
| 9 | **File Preview Extension contract** (`previewers[].extensions/priority`; extension returns data) | CONTRACT | VeloFiles `PreviewMode` union + inspect dispatcher + raster guard | 0 | ≤ 1 MiB | S | **ADAPT** |
| 10 | **Database client** (SQLite first: no net, no TLS, no secrets; capped streaming results, RowSink export, session/aux split, server-enforced read-only) | EXTENSION-PROCESS | datum — **no license: design only, we write the code** | 0 | child not spawned until connect | L | **IDEA** |
| 11 | **Cloud drives / remote files** | EXTENSION-PROCESS | OwlCommander System32 `sftp.exe`/`curl.exe` providers (a child per listing/transfer; no library) | 0 | 5–15 MiB child per transfer | M | **ADAPT** |
| 12 | **Structure queries** (outline + locals captures for 20 languages, one naming scheme; fold rules) | QUERY FILES | comonad `structure/` 22 `.scm` / 226 lines | 0 | 0 (scode-syntax's grammars already resident) | S | **ADAPT** |
| 13 | **PDF viewer** | EXTENSION-PROCESS | **none of the seven has a cross-platform one** (VeloFiles: WinRT `Data.Pdf`, Windows-only, in-process). Copy the shape only: page-at-a-time, disk-cache key with eviction, clamps; render with pdfium/mupdf in a sidecar | 0 | per page, cached on disk | M | **IDEA (build our own)** |
| 14 | **3D / spreadsheet preview** | EXTENSION-PROCESS | VeloFiles `file-preview-pack` sidecar protocol (mesh3d header + bytes; table rows) | 0 | bounded by `framed-v1` reply caps | S | **ADAPT** |
| 15 | Disk-space analysis | EXTENSION-PROCESS | VeloFiles `disk-tree` (6 k LOC) | 0 | while the panel is open | M | **ADAPT** |
| 16 | Command table → menu/palette/leader (keys as data) | UI-IDEA | nsvim R26 | 0 | 0 | S | **IDEA** |

## 4. What we do **not** take (and the cost it would have added)
| skip | source | why |
|---|---|---|
| Any TSX UI stitched into the IDE | all seven | owner rule; UI stays separate from the core |
| giallo syntax highlighting | comonad | ~94 MiB RSS, EUPL-1.2; scode-syntax covers it |
| quick-open / search ranking, tree poll/replace/timing helpers | comonad, VeloFiles | scode already covers these |
| upstream polling | comonad TSX: ~7 `git` processes/s with a folder open; VeloFiles git plugin 45 ms/250 ms polls, quick-search 1.5 s loop, service `svc-usn` 1.5 s poll; OwlCommander STA pump 62 wakeups/s, drive monitor 10 Hz, search `boot_warm` 1.5 s after start | all replaced by notify watches while open |
| caches that outlive their feature | OwlCommander `MftCache` (~125 MiB at 1M files, no eviction), name index, unbounded icon map; gitublo two unbounded statics + 4 MiB gix cache per open; VeloFiles 8-mesh ring cache never released, fontdb for process life | evict on close |
| lane defaults | lane | prewarms every agent CLI on chat mount, parks 6 for 30 min, 16-thread loopback server, WebKit host at launch |
| nsvim lifecycle | nsvim | 11 threads at launch, LSP servers **never stopped** after first open, full project walk + `git status` at startup |
| datum code | datum | no license |

## 5. Recommended order (each wave ends with the §2 measurements)
1. **W89 — `scode-ext`**: manifest + permissions + trust, process supervision with a Linux backend, NDJSON transport with caps, "extension ships data, IDE renders" contract. Host idle = 0, proven.
2. **W90 — first three extensions**: git viewer (gitublo core as a sidecar), image preview (bounded policy), archive browsing (ZIP). Measure closed/open/closed.
3. **W91 — Vim mode** (in-process, pure) and **ACP agents panel** (lane wire + TLA+ first, per the specs rule).
4. Then: annotations, smart rules, PDF viewer (our own), DB client (our own), cloud drives.
