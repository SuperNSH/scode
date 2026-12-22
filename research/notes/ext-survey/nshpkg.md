# nshpkg — the extension and dynamic-content channel for scode

| | |
|---|---|
| Status | historical research note — **architectural conclusions superseded by `docs/ARCHITECTURE-EXTENSIONS.md`** (verified NSH docs quotes remain valid) |
| Owner | orchestrator |
| Last updated | 2026-12-21 |
| Depends on | `research/notes/ext-survey/SUMMARY.md` §2 (scode-ext), `research/probes/w29-uiready/contract/` (UI-facing API) |

Sources: https://nsh.dev/docs/nshpkg/, `/docs/extensions`, `/docs/sandbox-and-capabilities`, `/docs/signed-packages`, `/docs/ota-updates`.

## 1. What nshpkg is (verified)
- A `.nshpkg` is **TSX/JS only**: bundle + QuickJS bytecode + source map + assets, built by `nsh publish` into one signed file (`nshpkg` §"nshpkg"). **"What the package replaces or adds is the JS/TSX part, never the Rust part."** Rust, `nsh.json` keys, permissions and extra capabilities need a new app build (`nshpkg` §"What a package carries"; `ota-updates` §"OTA or a new app build").
- Two load modes: **instead of** the app's module (OTA update of scode's own UI) or **next to** it (**extension package**: adds pages, tools, menu items).
- **Extension packages** (`extensions`): built `nsh publish --extension --host <app id> --api MAJOR.MINOR`; the host declares `"extensions": { "api": "1.0", "roots": [...] }` in `nsh.json`; the host calls `Extensions.activate(api)` once its registries exist; an extension's default export is `activate(api)`; `nsh publish` refuses an `--api` the app does not run; API is MAJOR.MINOR (built for 1.2 runs on 1.2–1.9, not 1.1 or 2.0). `Extensions.list()` → running / trial / incompatible / failed. Per-extension trial and rollback; per-extension update feed (`nsh update-manifest`, `checkForExtension`/`downloadExtension`/`installedExtensions` from `nsh/updater`). Ship with the app: `extensions/` beside `nsh.json`, verified at `nsh package`, installed at first start. Dev: `nsh run ../app --extension .`.
- **What an extension may import**: NSH's modules (shared instance, reactive graph, contexts, components), **the host app's Rust modules** (`--app <dir>`; stays an import against the host's `nsh.lock`), anything else is bundled into it. Assets live under `asset:/ext/<id>/`.
- **Limits** (`extensions` §"Limits", verbatim): "An extension is as trusted as your app's code. It runs in the same VM, with the same access." — "An extension cannot be unloaded. Disabling one takes effect at the next start." — "An extension shares the app's storage. Prefix its keys with its id." — "It may not have Rust code of its own (`rust`, `root`)."
- **Capabilities** (`sandbox-and-capabilities`): declared in `nsh.json` — `network.{hosts,http[],sockets}`, `webview`, `statusBar`, `clipboard`, `picker`, `share`, `notifications`, `audio`, `application`, `homeDir`, `host: ["fn", "bridge.*"]`, `openUrl.schemes`, `windows.{kinds,max}`; "a package gets at most the installed app's"; unknown keys grant nothing.
- **Sandbox for code we must isolate** (mini apps / third parties): QuickJS VM per view, limits 256 MB heap, 4096 KB stack, 10 s evaluate, **2 s per call into JS**, 200 000 nodes, hardening in release builds; enforced in Rust because "nothing in JS is trusted".
- **Signing**: offline root key → release key certificate (app ids, time window); packages signed by release keys; bytecode is loaded only from signed resources/dev server/verified packages. `nsh keygen` / `nsh certify` / `nsh verify`.
- **OTA**: `nsh/updater` checks, downloads, restarts into a package; a package that fails at first start is deleted and the app runs what it ran before; desktop restarts into it, iOS/Android at next cold start; `minRuntime` and required nshm versions gate who is offered a package.

## 2. The scode extension architecture this gives us (three tiers)

| tier | what ships in it | how it is delivered | cost when installed but unused | isolation |
|---|---|---|---|---|
| **1 — Extension package** (TSX: pages, tools, menu items, commands, keymaps, themes-as-code, light logic) | `.nshpkg` via `nsh publish --extension --host dev.nsh.scode --api x.y`, signed under our `extensions.roots` | with the app (`extensions/`) or later via its own feed | bytecode only (KB–MB); **rule: `activate` registers, nothing else** — no views, timers, watches or fetches until the user invokes it | same trust as the app (so only our own or vetted packages here); capabilities cap the app as a whole |
| **2 — Native service** (the Rust cores from the survey: gitublo git core, darkline PDF/OCR, archive, ACP, vim mode, smart rules) | compiled into the app build; a sidecar binary or a feature-gated in-process crate; exposed to tier 1 through `ext/scode-native` as typed modules | **only with a new app build** (docs rule) | **0 MiB / 0 threads** until first use: process started on open, killed on close; in-process instance dropped on close | OS-level (separate process, rlimits/cgroup on Linux; Job Object on Windows) |
| **3 — Sandboxed add-in** (third-party heavy logic, or native logic shipped dynamically) | a **mini app** (own VM, 2 s/call, 256 MB) or a **WASM module** shipped as an asset of a tier-1 package, run by wasmtime with fuel + memory caps (PRD 070 / ADR-0005 E1; limits sized per tier as darkline sizes its scripts: 25 ms wall, 100 k steps, 2 MiB heap, 32 KiB output) | dynamically (inside the `.nshpkg`) | 0 while not invoked; runtime instance only while running | memory/time/feature limits enforced in Rust |

Why this is the lean answer: tier 1 is where **all the dynamism** lives (ship a feature when it's ready, fix UI without an app build, beta channels, paid tiers — all documented patterns); tier 2 is where **all the weight** lives, and it costs nothing until started; tier 3 is how third parties get native-speed logic without us shipping their Rust.

## 3. What the IDE must provide (the API object handed to `activate`)
One object, versioned MAJOR.MINOR, typed by a published `.d.ts` ("An extension never imports your app's JS … passes its API as one object"). Derived from the W29 UI contract (`research/probes/w29-uiready/contract/`):

| surface | calls | notes |
|---|---|---|
| commands | `registerCommand({id, title, when, run})`, `commands.execute(id, …)` | keys-as-data (nsvim R26): menu, palette and keybindings derive from one table |
| UI slots | `registerTool({id, label, order, render})`, `registerEditorTab`, `registerPanel(side)`, `registerStatusItem` | the registry-of-signals pattern from `nshpkg` §"Pro edition"; a slot with nothing registered is hidden |
| workspace | `openFiles`, `activeDocument`, `readDocument`, `applyEdit` (dirty-tracked, one `EditBatch`), `onSave`, `selection` | goes through ADR-0013's shared document — an extension never gets a copy |
| diagnostics / quick pick / notifications | `setDiagnostics(source)`, `showQuickPick`, `showMessage`, `showPrompt` | reuses scode-app's prompts |
| native services | `services.connect("git" | "pdf" | "archive" | "acp" | …)` → typed NDJSON client with caps | starts the sidecar on first call; the client's `close()` kills it |
| file-type handlers | `registerPreviewer({extensions, priority, render(data)})` | VeloFiles contract: the extension returns **data**, the IDE renders |

Versioning discipline (docs): add with a minor, change/remove with a major; the object's shape must stay stable within a major; `nsh publish --extension` refuses mismatched API.

## 4. Budgets and how to prove them
| item | budget | method |
|---|---|---|
| installed-but-unused tier-1 extension | ≤ 1 MiB bytecode + 0 timers / 0 watches / 0 network | RSS delta of the app before/after install with the feature closed; context-switch delta over 60 s |
| tier-2 service, idle | 0 MiB, 0 threads, 0 wakeups | no process in `pgrep -f scode-<service>`; nothing in `/proc/<pid>/task` |
| tier-2 service, in use | ≤ 150 MiB, ≤ 10 % of one core while idle-open | `VmHWM` of the sidecar; `perf stat -e task-clock` over a scripted action |
| tier-3 add-in | the sandbox's own limits (256 MB / 2 s) + fuel/memory caps for WASM | enforced by the runtime; probe with a runaway add-in |
| released on close | back to the idle numbers within 1 s | closed → open → closed RSS trace |

## 5. Decisions for the owner
1. **Adopt nshpkg extension packages as the only dynamic channel for TSX** (official, signed, versioned, OTA) — no home-grown TSX plugin loader.
2. **Native cores ship in app builds only** (docs rule); every one is feature-gated and lazy. Third-party native logic goes WASM (tier 3).
3. **Our own UI goes OTA** via `nsh/updater` with the first-start rollback — optional, separate decision (store policies differ per platform).
4. Extension trust roots: `extensions.roots` with a certificate for `dev.nsh.scode.*`; keep the root offline.
