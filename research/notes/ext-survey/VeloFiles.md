# ext-survey — VeloFiles (the plug-in model + file-preview candidate)

| | |
|---|---|
| Status | done (static read; no builds, no cargo commands) |
| Owner | VeloFiles survey agent (pi) → orchestrator t5g |
| Last updated | 2026-12-22 |
| Depends on | `references/VeloFiles` @ `5a33510` (v0.5.0 build 8, 2026-12-20; `shixiaozhong/VeloFiles`, MIT), `research/notes/ROOT-CORE-SUMMARY.md`, `docs/prd/070-extensions.md`, `docs/adr/0005-extension-runtime.md`, `docs/adr/0006-process-model.md` |

Verified = file read in this clone (paths relative to `references/VeloFiles/`). Assumed = my estimate, not measured here; nothing was built or run (11 GB box, no swap). No tokei/cloc on the box; line counts are `wc -l`. Lockfile `name =` counts are a proxy for dependency weight, not binary size.

Read in full: `ext/plugin-process/*` (6 files + test), `ext/plugin-host/*` (lib, service+tests, trust, script, script_vm, bin, examples, `trusted-publishers.json`, fault fixture), `ext/file-preview/{lib,types,sidecar,pdf,raster}.rs`, `ext/smart-rules-core/{lib,service(head),types}`, `plugins/*/plugin.json`, `plugins/{smart-collections,smart-organize}/src/main.rs`, `src/store/plugins.ts`, `src/components/settings/PluginRuntime.tsx`, `src/components/preview/PdfPreview.tsx`, `README.md`, `DESIGN.md`, `docs/PLUGINS.md`, `docs/DEVELOPMENT.md`, `nsh.json`, `LICENSE`. Read partially (heads + targeted greps): `file-preview/{svg,inspect,model3d/*}.rs`, `quick-search/*`, `disk-tree/*`, `explorer-fs/src/{lib,archive*,archive/browse}.rs`, `plugins/{file-preview-pack,git-integration,file-hasher,image-tools}/src`, `src/store/{gitStatus,gitWatch}.ts`, `src/components/{QuickLookModal,DetailsPane}.tsx`, `AppRuntime.ts`.

## 1. What it is

- A **Windows-only native file explorer** on Native Shell (NSH): TSX UI, eight Rust crates under `ext/` — six bridged with `#[native_module]`/`#[module]` (`nsh.json` dependencies), two plain libraries (`plugin-process`, `smart-rules-core`). 55 k lines of Rust+JS across `ext/` and `plugins/` (`wc -l`).
- Its **plug-in system is the reason to read it**: a two-track, on-demand, out-of-process model — `script` (QuickJS in a dedicated `VeloFilesPluginHost.exe`) and `sidecar` (any native exe over stdin/stdout) — with a pooled process supervisor, Windows Job Object limits, an AppContainer broker for read-only file access, Ed25519-signed packages and a post-consent tamper receipt. Nothing plugin-related is resident until a file type or a context menu triggers it.
- The **File Preview Extension** is a sidecar that registers `contributes.previewers[{extensions, priority}]`; it returns data (markdown/code/text/table/kv/image/`mesh3d` binary) and the host renders it. The host never runs plugin UI. Core preview (`ext/file-preview`) itself decodes nothing for images/video/audio (file URLs to NSH `<Image>`/`<Video>`), rasterizes SVG with resvg, renders PDF pages with WinRT `Data.Pdf`, and renders 3D meshes with wgpu via `nsh-gpu` — all lazily.

### 1.1 Architecture

| Layer | What | Verified |
|---|---|---|
| UI | NSH TSX (`src/`, ~200 files). Signals + `blocking(...)` for every native call. One `setInterval` for plugin runtime stats (2 s) only while Settings → Runtime is mounted (`src/components/settings/PluginRuntime.tsx`). | yes |
| Bridge | `nsh-core` `prelude::*`: `Registry`, `#[native_module("name")]`, `#[module] impl X { pub (async) fn }`, `JsObject` derive, `blocking()`; `nsh-gpu` `registry.gpu_renderer("file-preview/model3d", …)` (`ext/file-preview/src/lib.rs`). | yes |
| Core crates | `explorer-fs` 12,703 LOC, `os-shell` 12,431, `disk-tree` 6,025, `quick-search` 5,761 (+ service bin), `file-preview` 4,539, `plugin-host` 2,744, `smart-rules-core` 1,515, `plugin-process` 1,202. Each its own `[workspace]`, its own `Cargo.lock`, its own benchmark/tests (`docs/DEVELOPMENT.md`). | yes |
| Processes | App process; `VeloFilesPluginHost.exe` (QuickJS worker, pooled); plugin sidecars (pooled); optional `VeloFilesIndexService.exe` (Windows SCM service, LocalSystem, named pipe) — not a plugin, installed by the user from Settings. | yes |
| Threads at rest | App: none plugin-owned at idle (pool/registry statics empty; reaper thread exits when the pool empties — `ext/plugin-process/src/pool.rs` `start_reaper`). Service: `svc-idle-watchdog`, `svc-usn-*` 1.5 s poll loop, pipe acceptor — **permanent once installed**. | yes (code) / assumed (RSS) |

## 1.2 The plug-in model in detail (the candidate for scode)

### 1.2.1 Manifest (`plugin.json`) — verified `ext/plugin-host/src/lib.rs` `MinimalManifest`, `src/store/plugins.ts` `PluginManifest`, `docs/PLUGINS.md` §二

| Field | Values / rule | Enforced where |
|---|---|---|
| `id` | `[A-Za-z0-9][A-Za-z0-9._-]{0,79}`, no `..`, no trailing `.`; install dir = `<plugins>/<id>` and must equal it | Rust `validate_plugin_id`, `scan_inventory` |
| `runtime` | `"script"` \| `"sidecar"` (only two) | Rust `validate_plugin_dir` |
| `entry` | relative path inside the package, `..`/root rejected; must exist; must equal manifest on every use | Rust `validate_relative_subpath`, `checked_entry_in` |
| `permissions` | ≤ 24 from an allowlist of 7: `fs:read`, `fs:write`, `fs:delete`, `fs:read-selected`, `shell:exec`, `clipboard:read`, `clipboard:write` | Rust; script bridge re-checks per call (`script_vm.rs` `require_perm`); `run_script_plugin` refuses if the caller asks for more than declared |
| `sandbox` | `"selected-files-v1"` ⇒ `sidecar` only, must declare `fs:read-selected`, no other permission than clipboard | Rust |
| `workerProtocol` | `"framed-v1"` ⇒ pooled worker loop behind `--velofiles-worker-v1`; absent ⇒ one-shot per call | Rust `pool.rs`/`protocol.rs`, TS passes `plugin.id` or `null` |
| `contributes.previewers[]` | `{ id, extensions[], priority? }` — **the File Preview Extension registration** | TS only (`findPreviewPluginForExt`) |
| `contributes.actions[]` | `{ id, title(Zh), icon, contexts[file,dir,background], selection[single,multiple,any], extensions[] }` → context-menu entries | TS only (`getMatchingPluginActions`) |
| `contributes.settings[]` | `{ key, type: boolean\|select\|string\|number, title(Zh), description(Zh), default, options[{value,label(Zh)}] }` → auto-generated settings UI; values passed as `ctx.settings` | TS |
| `contributes.virtualFolders[]` | `{ scheme, protocol }`; only `official.smart-collections` with a valid signature + `fs:read` may own `smart://` (`plugins.ts` `activeVirtualFolderProvider`) — third parties cannot register URIs | TS + Rust trust |
| `official`, `minAppVersion`, `category`, `tags`, `nameZh`… | `official` in the manifest is **advisory only**; identity comes from the signature (`trust.rs` doc). `category` inferred from contributes/tags if absent | TS `inferPluginCategory` |

Gap vs PRD 070 §5: the Rust `MinimalManifest` has no `deny_unknown_fields` (only `trust.rs` `Publisher`/`Envelope` do), so unknown manifest keys are silently ignored; 070 requires them to be an error. Keep 070's rule.

### 1.2.2 Runtimes — verified

| Track | Who runs it | What it can do | Isolation |
|---|---|---|---|
| `script` | `VeloFilesPluginHost.exe` found **next to the app exe** (never PATH; `script.rs` `worker_path`) | `exports.preview(ctx, velo)` and `exports.actions[id](ctx, velo)`; `velo.{settings, ui.notify, clipboard.writeText, fs.{readText,listDir,writeText,createFile,createDir,rename,copy,move,trash}}` | **VM-level, not OS**: fresh QuickJS `Runtime` per request (even on a reused worker), 32 MiB heap, 512 KiB stack, interrupt handler on the deadline, no `require`/`fetch`/timers; the only host surface is `__veloHostCall(op, json)` which checks the declared permissions. Runs as the user. |
| `sidecar` | any executable | anything (full user token — `docs/PLUGINS.md`: "二进制插件拥有当前用户的系统权限") | Windows Job Object: `KILL_ON_JOB_CLOSE`, 1 GiB commit, 32 processes; spawned `CREATE_SUSPENDED`, assigned, then resumed (`windows.rs`). `shell:exec` is only a declaration (git plugin spawns `git`). |
| `sidecar` + `sandbox` | temp copy of the exe | read the selected files through brokered read-only handles; write JSON to stdout | **OS-level**: per-call AppContainer profile, 1-process Job, explicit inherited-handle list (stdin/stdout/NUL), allowlisted 8 env vars, empty cwd/path list, `DuplicateHandle` of broker-opened `File`s after job assignment, resume; no fallback (`sandbox.rs`). |

### 1.2.3 Transport — verified `ext/plugin-process/src/{lib,protocol,pool}.rs`, `ext/plugin-host/src/{service,script}.rs`, `docs/PLUGINS.md` limits table

| Mode | Used by | Request → response | Caps (quoted) |
|---|---|---|---|
| one-shot `run`/`run_named` | sidecar action without `workerProtocol`; preview without pool; sandboxed action | JSON on stdin, EOF; stdout; first 4 KiB of stderr kept as diagnostic; exit code checked; **one deadline covers write, both pipes and exit** (3 pipe threads, `try_wait` every 5 ms) | action 30 s / 4 MiB (clamp 0.5–120 s); preview 20 s / 64 MiB; sandbox 4 MiB |
| `framed-v1` | `file-preview-pack`, `image-tools` (manifest `workerProtocol`); **all** script calls | 12-byte header `u64 LE seq (from 1) + u32 LE len` + payload; reply must echo the seq (rejects duplicate/stale frames); `serve()` helper runs the same binary as one-shot when the flag is absent | request ≤ 32 MiB; reply 16 MiB script / 64 MiB preview / 4 MiB action; preview idle TTL 30 s, script/action 60 s; 256 uses then retire; ≤ 2 in flight per plugin; pool ≤ 8 workers, global ≤ 8 processes (`Permit`); `mesh3d` = first line JSON + raw 12 B/vertex bytes |
| NDJSON service | `git-integration`, `smart-collections`, `smart-organize` | one JSON line per request (`validate`/`start`/`poll`/`cancel`/`group`/`writable`/git ops) → one line | 5 s per request, 8 MiB per line, `sync_channel(16)` then "busy"; **session discarded on any error, never replayed**; package integrity verified only when starting an image (`service.rs` `call_installed`) |
| script envelope | host ↔ QuickJS worker | `ScriptRequest` JSON → `Result<ScriptPluginOutcome, String>` JSON | 15 s preview / 30 s action (`plugins.ts`), 16 MiB |

Fault handling (verified `pool.rs`, `service.rs`, tests `service/tests.rs`): transport error ⇒ slot dropped, consecutive-failure counter++ ; 3 ⇒ plugin paused 30 s (`monitor::tripped`); a valid reply resets it; `stop(plugin)`/`stop_all` drop slots and invalidate calls already queued (`Slot.stopped`); `Drop for Process` kills without waiting; descendants die with the Job (`timeout_removes_descendants` test). The comment on `run_reused` is the rule to copy: *"Never replay a request: a timed-out action may already have written files."*

### 1.2.4 Lifecycle (sidecar preview call, end to end) — verified

1. Space on a file → `inspectFileWithPlugins(entry)` (`src/store/plugins.ts`).
2. `findPreviewPluginForExt(ext)`: among **enabled** plugins, the previewer whose `extensions` contains the ext with the highest `priority` (default 10); no wildcard, empty list matches nothing.
3. `PluginHost.resolvePluginEntry(id, entry)` → `checked_entry_in`: re-reads and re-validates `plugin.json`, then `trust::inspect(installed=true)` → **SHA-256 of every file in the package** and comparison with `.vf-approved`.
4. `FilePreview.runPreviewSidecar(exe, path, reqJson, 20000, pluginId | null)` → `plugin_process::run_reused` (framed) or `run_named`.
5. `Permit::acquire` (≤ 8) → `pool.reserve` (reuse an idle slot of the same plugin+exe+kind, else spawn; evict the oldest idle if 8; "busy" if 2 in flight) → `Process::start`: `CREATE_NO_WINDOW | CREATE_SUSPENDED`, Job assign, resume → I/O thread `plugin-worker-io` writes the frame and blocks reading the reply.
6. `pool.finish`: ok ⇒ uses++, `idle_since = now`; at 256 uses the worker is replaced. Error ⇒ counter, slot dropped.
7. Reaper thread `plugin-idle-cleanup` (1 s tick) drops idle workers past TTL and **exits when the pool is empty**. So idle cost is exactly 0 MiB / 0 % once the TTL elapsed; worst case retention after closing the panel is 30 s (preview) / 60 s (script, action).
8. `parse_sidecar_stdout` → `FilePreviewResult` (`PreviewMode` union); `mesh3d` bytes go straight into an in-process ring `store_cached_mesh` and the GPU renderer reads them by `meshId` (`model3d/mod.rs`, `gpu.rs` `ensure_mesh`).

Script path: `runScriptPlugin` → permission-subset check → `script::execute` → `run_reused(WorkerKind::Script)` to `VeloFilesPluginHost.exe` → harness wraps the file as a CommonJS module, calls the export, settles `{ok,result|error}` → `ScriptPluginOutcome { resultJson, mutated, notices, clipboardText, trashPaths, mutations }` → TS `applyScriptSideEffects` **performs** clipboard write, trash (via `OsShell.trashEntriesAsync`), undo-stack records, tag migration, folder-size invalidation, refresh, toasts. The plugin never touches the UI or the undo stack.

Disable/uninstall: `setPluginEnabled(false)` → `PluginHost.stopService(id)` (drops pool slots + the persistent service); uninstall removes the dir. Services restart on next use.

Startup cost (verified): `pluginsHydrated` runs at module import and `AppRuntime.ts:92` awaits it with `prefsHydrated`. It scans every plugin dir and hashes every file (step 3 logic). O(total plugin bytes) per launch, on a blocking thread; small for the official packs (607 KiB largest, `plugins.ts` seed catalog) but a startup scan nonetheless.

### 1.2.5 Trust, install, signing — verified `ext/plugin-host/src/{lib,trust}.rs`, `trusted-publishers.json`, `examples/sign_plugin.rs`

- Package = `.vfplugin` (zip; flat or one wrapper dir) or a folder. Limits: 512 files, 128 MiB uncompressed, `enclosed_name()` against traversal; `.git`/`target`/`node_modules` skipped on folder install. Optional package SHA-256 from the catalog.
- **Two-phase install**: `install_plugin_archive(path, sha, approval=None)` extracts to `._staging_*`, validates, computes an **approval digest** and returns the record **without installing**; TS shows the review dialog (`PluginReview`, `finishPluginReview`); commit re-extracts with `approval=<digest>` and `commit_staged_plugin` refuses if `approved != record.approval` ("Plugin changed after permission review"). The digest is written as `.vf-approved`; every later scan/use recomputes it — tampering after consent is detected. Stop services, rename old → `._backup_`, rename staging → final, rollback on failure.
- `plugin.sig` = `{ key, signature }` Ed25519 over `("VeloFiles.plugin.v1", { "rel/path": sha256, … })` sorted; covers `plugin.json`, entry, assets; excludes the signature and the receipt; reparse points rejected; `plugin.sig` ≤ 4 KiB.
- Keys are pinned in `ext/plugin-host/trusted-publishers.json` (`name`, `namespace` ending in `.`, base64 32-byte key); a key may only sign ids under its namespace, and **only the `official.` key can sign `official.*`**; manifest `official: true` grants nothing. Unsigned packages cannot replace a signed install; a namespace that has a pinned key requires a signature.
- Online installs require a publisher; `.vf-approved` is host-generated and "不可打包" (not shippable in a package).
- Signing key handling for release: seed via stdin or DPAPI file outside the repo, `scripts/{setup-plugin-signing,plugin-signing}.ps1`, `examples/sign_plugin.rs` refuses a key inside the staging dir.

### 1.2.6 How a File Preview Extension registers for a file type — verified

| Step | Where | What |
|---|---|---|
| Declare | `plugins/file-preview-pack/plugin.json` | `"contributes": { "previewers": [ { "id": "model3d", "extensions": ["stl","obj","glb","gltf","3mf"], "priority": 100 }, { "id": "spreadsheet", "extensions": ["xlsx","csv","tsv","jsonl","ndjson"], "priority": 90 }, { "id": "document", "extensions": ["docx"], "priority": 90 } ] }`, `"runtime": "sidecar"`, `"workerProtocol": "framed-v1"`, `"permissions": ["fs:read"]`, `contributes.settings[]` for `detail`/`maxTableRows` |
| Resolve | `src/store/plugins.ts` `findPreviewPluginForExt` | highest priority among enabled plugins; `findRecommendedPluginForExt` otherwise → **inline "Enable" (installed, disabled) or "Install" (in catalog) button** in Quick Look and the Details pane (`QuickLookModal.tsx:569-640`, `DetailsPane.tsx:299`) |
| Request | `inspectFileWithPlugins` | `{ op: "preview", previewerId, path, name, extension, size, maxBytes, maxTris, settings, locale }`; deduplicated by a `pendingPreviews` map keyed on plugin id + install dir + version + file mtime + request |
| Dispatch | `plugins/file-preview-pack/src/main.rs` `run` | `plugin_process::serve(|input| …)`; **matches on `extension`, not `previewerId`** (the id is advisory today); errors come back as `{ok:false,error}` JSON, never a non-zero exit |
| Response | `docs/PLUGINS.md` §四.2-3, `ext/file-preview/src/sidecar.rs` | one line JSON: `kind ∈ markdown | code | text | table | kv | image` or `mesh3d` (JSON header + `vertexByteLen` bytes of `[ix,iy,iz,pad: i16, r,g,b,a: u8]`); host validates `vertexByteLen % 36 == 0` and the available length |
| Render | host | `normalizeScriptPreviewOutput` / `parse_sidecar_stdout` → `FilePreviewResult` → existing NSH components (`Markdown`, code, `TablePreviewBody`, `PdfPreviewBody`, `Model3dViewer`); **the extension ships no UI** |

The same contract serves `script` previewers (`exports.preview` returning `{kind, …}`) — one render union, two producers.

### 1.2.7 Monitoring — verified `ext/plugin-process/src/monitor.rs`, `windows.rs` `Sampler`, `PluginRuntime.tsx`

Per plugin, for the session: `calls, reused, failures, timeouts, trips, elapsed_ms`, P95 over the last 100, `paused`, and per live worker `pid, seconds, cpu %, workingSet, peakCommit, read, written` read from `QueryInformationJobObject` + `K32GetProcessMemoryInfo` (CPU cached 250 ms). No payload, path or output is kept. The panel polls `runtimeSnapshot` every 2 s only while mounted and offers "Stop process" → `stopService(id)`.

### 1.2.8 What it adds to, and lacks against, scode's PRD 070 / ADR-0005

| Topic | PRD 070 / ADR-0005 (scode) | VeloFiles (verified) | Take |
|---|---|---|---|
| Tiers | E1 WASM (M4); E2 "Bun/Node or QuickJS process" is an M5 spike with no design | E2 shipped twice: QuickJS script tier + native sidecar tier | Use as the written E2 design input; measure QuickJS vs Bun in the spike |
| Supervision | "supervisor restarts host… with backoff" | TTL reaper, 256-use recycle, ≤ 2/plugin, ≤ 8 global, never-replay, 3-strike breaker, kill-on-close Job | ADOPT (rows 1, 2, 6, 7) |
| Transport | MessagePack over socket/pipe, ids, cancellation, backpressure | stdin/stdout: one-shot, 12-byte framed with seq echo, NDJSON; per-kind byte caps; "busy" instead of queues | ADAPT framed-v1 for E2 sidecars; keep 070's RPC for the WASM host |
| Sandbox | wasmtime fuel/epoch/memory, empty WASI | Job Object (Windows) + QuickJS limits + AppContainer broker (Windows) | ADAPT as the Windows backend of E2; Linux/macOS equivalents absent in the repo |
| Manifest | `api` range, activation events, capabilities deny-by-default, unknown keys = error | permission allowlist, `contributes.{previewers,actions,settings,virtualFolders}` read before any code runs; unknown keys ignored by Rust | Keep 070 rules; add `previewers[].priority`, the `settings[]` schema, `minAppVersion`, per-arch packages |
| Preview registration | none | `previewers[{extensions, priority}]` → host-rendered closed union | ADAPT as scode's File Preview Extension contract |
| Trust | Ed25519 over manifest+hashes, trusted roots, revocations | Ed25519 over the full file inventory, **namespace-bound keys**, **approval receipt**; no revocation list | ADOPT receipt + namespace binding; keep 070's revocations |
| Permissions UX | 6 steps, re-consent on change | two-phase install (preview → dialog → commit with digest) | ADAPT |
| Writes | all through host API | script writes recorded as data and replayed into the host's undo stack; trash deferred to the host | ADAPT the "mutations as data" contract |
| Lifecycle | `activate/deactivate`, activation events | stateless per call; persistent loop only for declared services; disable = kill | Keep 070's model for WASM; copy "stateless by default" for sidecars |
| Missing in VeloFiles | — | no `commands` → palette, no events/timers/network in JS, no `api` range, no revocation, `previewerId` not dispatched on, Windows-only sandbox/PDF/NTFS | — |

## 2. Candidates

Idle = feature not open (after TTL). In-use = panel open, no interaction. All MiB/CPU are **assumed** from the design unless quoted. Budgets: idle 0 MiB / 0 %; in-use ≤ 150 MiB, ≤ 10 % of one core.

| # | candidate | what it does | code paths (verified) | kind | heavy deps | idle MiB / in-use MiB / in-use CPU | effort | license | verdict |
|---|---|---|---|---|---|---|---|---|---|
| 1 | `plugin-process` supervision core | one-shot run, framed-v1 protocol + `serve()`, per-plugin worker pool with TTL/uses/caps/2-in-flight, breaker, `Permit` global cap | `ext/plugin-process/src/{lib,protocol,pool}.rs` (534 LOC) | CORE-CRATE | serde (+`tempfile`, `windows-sys` on win) | 0 / < 1 host + child process / 0 % (I/O thread blocked in `recv`) | M | MIT | **ADOPT** — why: exactly the "≤ 0 MiB until used, released after close" supervisor scode's E2 and LSP children need; reaper exits when empty; never-replay rule is written down and tested (`service/tests.rs`) |
| 2 | Job Object limits + `Sampler` | kill-on-close job, 1 GiB commit, 32 procs, spawn-suspended-assign-resume; CPU/WS/peak-commit/IO per job | `ext/plugin-process/src/windows.rs` (134) | CORE-CRATE (win) | `windows-sys` | 0 / kernel objects / 0 | S (win) + M (posix port) | MIT | **ADAPT** — why: keep as the Windows backend; Linux/macOS need `prctl(PDEATHSIG)`+rlimits/cgroups (not in repo); 1 GiB/32 are per plugin kind in scode (preview 256 MiB, action 64 MiB) |
| 3 | AppContainer read-only broker (`selected-files-v1`) | per-call AppContainer profile, temp exe copy with read+exec ACE, 1-proc job, inherited-handle list, env allowlist, `DuplicateHandle` of read-only `File`s, `handle-<n>` paths, no fallback | `ext/plugin-process/src/sandbox.rs` (327), `tests/sandbox.rs`, `plugins/file-hasher/src/main.rs:195-202` | EXTENSION-PROCESS (win) | `windows-sys` (Isolation, Authorization, JobObjects) | 0 / temp copy on disk, ~1–3 ms profile create / 0 | M (win) | MIT | **ADAPT** — why: the only OS-level "read these files, nothing else" mechanism in the repo and the right shape for scode's `fs.read` capability on Windows; Linux: fd passing over `SCM_RIGHTS` + landlock (to write) |
| 4 | Install / scan / manifest validation | staging dir, zip traversal guard, 512 files/128 MiB, two-phase commit with backup+rollback, `validate_plugin_id`, per-use re-validation | `ext/plugin-host/src/lib.rs` (1,036 incl. tests) | CORE-CRATE | `nsh-core` (bridge only), `zip`, `sha2` | 0 / < 1 transient / ~0; **startup: hashes every plugin file each launch** | S | MIT | **ADAPT** — why: drop `#[module]`/`JsObject` for plain Rust; cache the integrity check by (path, len, mtime) or do it at first use instead of at boot |
| 5 | Trust: Ed25519 envelope, namespace-bound keys, approval receipt | `plugin.sig` over sorted inventory; `official.` key only for `official.*`; `.vf-approved` digest; unsigned cannot replace signed | `ext/plugin-host/src/trust.rs` (231), `trusted-publishers.json`, `examples/sign_plugin.rs` | CORE-CRATE | `ed25519-dalek`, `base64`, `sha2` | 0 / < 1 / ~0 (streams 32 KiB) | S | MIT | **ADOPT** — why: a complete, tested implementation of 070 §7 signatures **plus** two things 070 lacks: tamper-after-consent detection and namespace squatting prevention |
| 6 | Persistent NDJSON service slots | 5 s/request, 8 MiB line, `sync_channel(16)`→busy, verify-on-spawn only, discard session on error, stop invalidates queued calls | `ext/plugin-host/src/service.rs` (217) + `service/tests.rs` (273) | CORE-CRATE | `plugin-process` | 0 / 1 child per persistent plugin + 1 host thread / 0 % | S | MIT | **ADOPT** — why: the "long-running extension" model with the strictest no-replay semantics in the repo; recovery after crash/hang/oversize is tested under 2 s |
| 7 | Usage registry (`monitor.rs`) + runtime panel | per-plugin counters, P95(100), per-worker job CPU/WS/IO; TSX panel with Stop button | `ext/plugin-process/src/monitor.rs` (161); `src/components/settings/PluginRuntime.tsx` (122, UI-IDEA) | CORE-CRATE (+UI-IDEA) | serde | 0 / < 1 / 0 % (panel polls 2 s only while open) | S | MIT | **ADOPT** — why: gives scode the "attach numbers" evidence per extension for free; UI part is an idea only |
| 8 | QuickJS script tier (`VeloFilesPluginHost.exe`) | fresh `Runtime` per request, 32 MiB heap, 512 KiB stack, interrupt deadline, permission-gated `__veloHostCall`, frozen `velo` SDK | `ext/plugin-host/src/{script_vm.rs (594), script.rs (92), bin/VeloFilesPluginHost.rs (29)}` | EXTENSION-PROCESS | `quickjs-jit 0.15.1` (rquickjs API), serde_json | 0 / child ≈ 3–6 MiB + JS heap ≤ 32 MiB → ≤ ~40 / 0 % between calls; 1 core during a call | M | MIT | **ADAPT** — why: a working, bounded QuickJS E2 data point for the M5 spike; cut: no timers/events (fine for scode v1 "no ambient clock"), keep fresh-runtime-per-call |
| 9 | "Mutations as data" contract | worker records `rename/move/copy`, queues `trashPaths`, returns `clipboardText`/`notices`; host applies with undo, tag migration, cache invalidation | `script_vm.rs` (`HostState`), `src/store/plugins.ts` `applyScriptSideEffects` | EXTENSION-PROCESS (contract) | — | 0 / < 1 / 0 | S | MIT | **ADAPT** — why: the concrete form of "UI stays separate from the core; writes go through the host" (PRD 070 §3, 030 §2); map to scode `TextEdit`/file-op records |
| 10 | `smart-rules-core` | multi-root predicate query (name/extension/category/size/modified/type/tag × 20 ops, glob+regex with 2 MiB regex limit), AND/OR, paging job protocol (`validate/start/poll/cancel`, 512/page, 4 concurrent, 120 s), `smart://` virtual folder | `ext/smart-rules-core/src/{lib (7), query (975), types (207), ops (87), service (239)}` | CORE-CRATE | `regex`, `serde`, `serde_json` only — **no `nsh-core`, no OS deps** | 0 / ≤ 10,000 results × ~0.3 KiB ≈ ≤ 5 MiB + regex cache / 1 core while scanning | S | MIT | **ADOPT** — why: cleanest crate in the repo; portable; gives scode saved searches / smart scopes in the explorer with cancel + paging already specified; caps chosen against blowups |
| 11 | `PreviewMode` union + `inspect` dispatcher + raster guard | closed set `{Image,Svg,Video,Audio,Pdf,Model3d,Markdown,Code,Text,Table,KeyValue,Binary,Directory}`; ext → mode; PNG `IEND` completeness check; per-path version ledger before reusing a `file://` URL; md relative-image resolution; CSV ≤ 200 rows | `ext/file-preview/src/{types (133), inspect (308), raster (93), markdown (128), table (91)}.rs` | CORE-CRATE | `nsh-core` (derive only) | 0 / ≤ `maxBytes` text / ~0 | S | MIT | **ADAPT** — why: this *is* the File Preview Extension result contract (data in, host renders); strip `PropEnum`/`JsObject`; scode's editor already covers Code/Text/Markdown |
| 12 | PDF page render (WinRT `Data.Pdf`) | page → PNG in `%TEMP%/nsh-file-preview-pdf`, key path+mtime+page+width, width clamp 480–1800, page 1 rendered during `inspect` | `ext/file-preview/src/pdf.rs` (161), `src/components/preview/PdfPreview.tsx` (75) | CORE-CRATE (win) | `windows` (`Data_Pdf`, `Storage`, `Storage_Streams`) | 0 / WinRT PDF DLL in-app ≈ 5–15 + ≤ ~17 MiB per 1800 px page / 1–2 cores per page | S (win) | MIT | **IDEA** — why: Windows-only and in-process (DLL stays loaded); copy the shape (page-at-a-time, disk cache key, clamps) into a cross-platform sidecar (pdfium/mupdf), add disk-cache eviction (none exists) |
| 13 | SVG rasterize (resvg) | `resvg 0.45`, system fontdb loaded **only if `<text`/`<tspan`**, mem cache 1,024 entries (clear-all), disk cache `%TEMP%/nsh-file-preview-svg`, 16 MiB input cap | `ext/file-preview/src/svg.rs` (319) | CORE-CRATE | `resvg` (usvg, fontdb, tiny-skia) | 0 / pixmap ≤ 1600²×4 ≈ 10 MiB + fontdb ≈ 5–30 MiB **retained for process life** / 1 core 10–300 ms | S | MIT | **ADAPT** — why: cross-platform and already lazy on fonts; cut: release/age the fontdb, bound the disk cache, move it into the preview sidecar so it dies on close |
| 14 | 3D mesh pipeline + `file-preview-pack` sidecar | sidecar parses STL/OBJ/GLB/glTF/3MF, simplifies to 150k/280k/600k tris, emits quantized 12 B/vertex stream; host ring cache (8) + wgpu 4×MSAA renderer via `nsh-gpu`, lazy pipelines | `ext/file-preview/src/model3d/{mod (196), gpu (1,035)}.rs`, `plugins/file-preview-pack/src/*` (2,847) | EXTENSION-PROCESS | `nsh-gpu`/wgpu 30 (host), `tobj`, `gltf`, `zip` (sidecar) | 0 / host ring **up to 8 × 10.1 MB at 280k tris ≈ 81 MiB kept after close** + GPU VBO; sidecar 30–80 MiB (≈ 2× at 600k, unbounded at "original") / turntable `rAF` when enabled | L | MIT | **IDEA** — why: scode has no 3D need; keep the *pattern* (sidecar emits compact binary, host renders by handle) and the lesson (ring cache has no release-on-close → scode must release explicitly) |
| 15 | Archive browse / extract / compress | list virtual dir in zip/7z/3mf/tar.{gz,bz2,xz,zst}/rar, password errors typed, extract selected entries, compress to zip/7z, GB18030/Big5/Shift-JIS zip-name fallback; preview inside archives | `ext/explorer-fs/src/archive.rs` (699), `archive/{browse (513), compress (510), extract (1,427)}.rs`, `archive/extract.rs`; `ext/file-preview/src/archive.rs` (1,152) | EXTENSION-PROCESS | `zip`, `tar`, `flate2`(zlib-rs), `bzip2-rs`, `lzma-rust2`, `ruzstd`, `sevenz-rust2`, `unrar-rs`(crypto-rust), `encoding_rs` | 0 / sidecar 5–30 MiB streaming (central directory of a 100k-entry zip ≈ 10 MiB) / 1 core while decompressing | M | MIT (repo); **verify `unrar-rs`/UnRAR terms before linking** (assumed restriction on RAR compressors) | **ADAPT** — why: real feature (open a `.zip`/`.tar.gz` as a folder in the explorer), idle 0 in a sidecar; carve `archive/` out of the 12.7k-LOC Windows crate into a standalone process |
| 16 | `image-tools` sidecar | convert/resize/strip EXIF; magic-byte detect, WIC fallback for AVIF/HEIC; framed-v1 reuse; WebP/PNG/JPEG/ICO | `plugins/image-tools/src/main.rs` (548) | EXTENSION-PROCESS | `image 0.25` (png,jpeg,webp,bmp,gif,ico), `windows` (Imaging) | 0 / decoded 24 MP RGBA ≈ 96 MiB + encoder → up to ~150 / 1 core | S | MIT | **IDEA** — why: not an IDE feature; keep magic-byte-before-extension and the WIC fallback for a future image preview extension; 24 MP decode sits at the budget edge |
| 17 | Git status badges plugin + TS glue | NDJSON service spawning `git status --porcelain=v2 -z --branch`, recursive `ReadDirectoryChangesW` (320 ms quiet / 1,400 ms max debounce), TortoiseGit-style overlays, ancestor bubbling, branch pill | `plugins/git-integration/src/*` (2,791), `src/store/{gitStatus (476), gitWatch (253)}.ts` | EXTENSION-PROCESS | none (spawns `git`) | child service while a repo is open; **UI polls every 45 ms (job channel) and 250 ms (`takeDirtyRepos`)** → assumed 1–3 % of a core permanently + wakeups | M | MIT | **SKIP** — why: the git viewer is being surveyed from gitublo; this one violates "no polling threads" twice; the overlay/ancestor-bubbling UX is a UI-IDEA only |
| 18 | `quick-search` crate (matcher, compact index, NTFS MFT/USN, pinyin) | whole-drive name search: `FSCTL_ENUM_USN_DATA`, USN journal, fuzzy/acronym/`ext:`/scope filters, pinyin, inline calculator; `FileRecord` 12 B, `FrnEntry` 10 B, one `Vec<u8>` name arena | `ext/quick-search/src/{lib (439), index (1,065), matcher (341), ntfs (659), volume (683), fallback (147), …}.rs` | CORE-CRATE | `pinyin`, `rayon`, `windows` (FSCTL, pipes) | in-process fallback: ≤ 45,000 entries/root, depth 8, **1.5 s USN poll thread + 6 s heartbeat thread once started** (`index.rs` `run_usn_watcher_loop`, `run_service_heartbeat_loop`) | M | MIT | **IDEA** — why: NTFS/USN is Windows-only and the poll loops are permanent once started; take only the arena layout (12 B records, sorted 10 B FRN table) as a memory idea for `scode-index` (already 30 MiB RSS at 200k files per ROOT-CORE-SUMMARY §6) |
| 19 | `VeloFilesIndexService` (SCM service) | LocalSystem service keeping a full MFT index for all fixed drives; named pipe `\\.\pipe\velofiles-index-v1`; standby after 20 s without heartbeat, "light sleep" after 15 s | `ext/quick-search/src/bin/velofiles_index_service.rs` (949), `service_ipc.rs` (737) | EXTENSION-PROCESS | as above | resident: ≈ 100–200 MiB for 1–2 M files (assumed from struct sizes + `HashMap<u64,DirNode>` ≈ 48–64 B/entry + pinyin `Box<str>`); comments claim "~3–5 MB standby", "~5–15 MB light sleep" (**claims, not measurements; working-set trim ≠ commit**) | L | MIT | **SKIP** — why: a resident admin service is the opposite of the idle-0 budget; whole-disk search is not scode's scope |
| 20 | `disk-tree` | multi-threaded scan per `scan_id`, treemap nodes, type breakdown, dedupe (blake3), health, per-scan `ReadDirectoryChangesW`; explicit `cancel/release/prune_idle_scans`; tab close releases (`src/store/tabsDiskTree.ts:72`) | `ext/disk-tree/src/{lib (963), scanner (849), tree (1,536), dedupe (1,328), health (533), watch (472), types (344)}.rs` | EXTENSION-PROCESS | `blake3`, `windows` (watch) | 0 after release / arena ≈ 100–200 B/file → 1 M files ≈ 100–200 MiB (**at/over budget**) / N cores while scanning, then 0 | M | MIT | **ADAPT** — why: "workspace disk usage" is a plausible P2 panel with the right lifecycle (scan on open, release on close); cut: `nsh-core` types → serde, Windows watcher → scode's `notify`, cap workers (2) and entries; fallback `pruneIdleScans` exists |
| 21 | `explorer-fs` (non-archive file ops) | copy/move planner, snapshots, delete jobs, hardlinks, folder sizes, properties, watch | `ext/explorer-fs/src/{ops (1,241), copy_snapshot (452), delete_job (540), hardlink (772), folder_size (531), transfer/* (1,131), watch (629), lib (3,121)}.rs` | CORE-CRATE | `windows` (Shell, Ioctl, Com), `sha2`, `blake3` | n/a | L | MIT | **SKIP** — why: a Windows file-manager core; scode-app already owns new/rename/delete; the path-reservation model for overlapping writes is a reference idea only |
| 22 | `os-shell` | context menus, shell thumbnails/infotips on STA workers, trash, drives, clipboard, drag-out, default handlers, packaged verbs, terminal | `ext/os-shell/src/*.rs` (21 files, 12,431 LOC) | CORE-CRATE | `windows` (22 features), `jpeg-encoder` | resident STA worker threads (CHANGELOG b13d967) | L | MIT | **SKIP** — why: pure Windows shell integration; scode needs at most "reveal in file manager" and "trash", which NSH/the app already provide |
| 23 | Quick Look + Details-pane preview UX | Space to preview, ←/→ to step, inline Enable/Install recommendation, Details pane mini preview, reduced-motion aware | `src/components/{QuickLookModal (889), DetailsPane (435), preview/MediaPreview (683)}.tsx`, `DESIGN.md` | UI-IDEA | — (NSH `<Image>`/`<Video>`) | 0 / image ≤ 64 MiB file via NSH, video decoder ≈ 30–80 MiB assumed / ~0 idle-open | S | MIT | **IDEA** — why: the "no handler → offer the extension inline" flow is the leanest discovery UX for preview extensions; never stitched into the core |
| 24 | `export-tree` script plugin | copy folder tree as ASCII/Markdown with depth + ignore list | `plugins/export-tree/{plugin.json, index.js (119)}` | EXTENSION-PROCESS | none (QuickJS) | 0 / ≤ 40 (script tier) / 0 | S | MIT | **IDEA** — why: a genuinely useful palette command for READMEs and a good first E2 sample (`fs:read` + `clipboard:write` only) |
| 25 | Other script samples (`batch-number`, `dev-snippets`, `ambient-wallpaper`) | rename prefixes; copy paths; wallpaper | `plugins/*/index.js` (30–57 LOC each) | EXTENSION-PROCESS | none | 0 / ≤ 40 / 0 | S | MIT | **SKIP** — why: file-manager features; the wallpaper plugin reaches into host settings by a private result field (`ambientWallpaper`) — the kind of coupling scode should not copy |
| 26 | Catalog / installer UI | baked seed catalog + GitHub-releases `plugins-registry.json`, per-arch packages (`windows-x64`, `windows-arm64`, `any`), proxy routes, review dialog, trust badges, legacy migration | `src/store/plugins.ts` `buildSeedCatalog`, `src/components/settings/{SettingsPluginsSection (1,550), PluginAccessDialog, PluginTrustBadge}.tsx` | UI-IDEA | — | 0 / settings only / 0 | M | MIT | **IDEA** — why: a working instance of 070 §7 "static index JSON with trusted roots"; the per-arch `packages` map and `minAppVersion` gate are worth copying into the index schema |
| 27 | `worker_bench` harness | A/B one-shot vs pooled on the release binaries, 101 calls × 2 orders, verifies bytes, prints CSV `plugin,reuse,first_ms,median_ms,p95_ms,mean_ms,total_100_ms` | `ext/plugin-host/examples/worker_bench.rs` (120) | CORE-CRATE | — | n/a | S | MIT | **IDEA** — why: **no results are committed anywhere in the repo**; scode-bench should get `ext_cold`/`ext_warm` scenarios with the same byte-equality check |

Counts: 27 candidates — **ADOPT 5 / ADAPT 9 / IDEA 8 / SKIP 5**.

## 3. How to keep scode lean with it

### 3.1 Load trigger and lifecycle per adopted/adapted piece

| Piece | Load trigger | Lifecycle (must hold) | Release proof |
|---|---|---|---|
| Supervisor (1, 2, 6, 7) | first call to an extension | no thread until a worker exists; reaper exits when the pool is empty; services only for extensions that declare one | `pgrep -P <app>` empty after TTL; thread count back to baseline |
| Preview extension (8, 9, 11, 13, 15) | file type match on open (Quick Look / editor side panel) | one-shot or pooled per call; TTL 30 s; ≤ 2 in flight per extension; result is data; host renders | RSS delta after close + 35 s == idle |
| Script tier (8) | command / file type | fresh runtime per call; 32 MiB cap; deadline; no timers/events | child RSS ≤ ~40 MiB while open; 0 after TTL |
| Read-only broker (3) | extension declares `fs.read` on selected files only | AppContainer per call; exe copied per call; 1-proc job | nothing resident |
| Trust (4, 5) | install / first use | hash at install; at start verify by (len, mtime) cache or at first use, **not** at boot | startup time unaffected by number of extensions (070 §12.6: ≤ 100 ms for 10) |
| `smart-rules-core` (10) | open a saved search / smart scope | pure library, in the app or in a sidecar; cancel flag; ≤ 10k results | RSS back after the view closes |
| `disk-tree` (20) | open the disk-usage panel | scan id owned by the tab; `release` on close; `prune_idle` | as above |
| Archive (15) | open an archive path | sidecar; framed-v1; central directory only while listed | as above |

### 3.2 What to cut from the upstream design

| Upstream behaviour | Why it breaks the budget or scode rules | Cut |
|---|---|---|
| Startup hashes every plugin file (`pluginsHydrated`, awaited before first render) | O(bytes) scan at boot, before the user asked for anything | verify at install, cache by (len, mtime), re-verify at first use |
| Mesh ring cache of 8 with no release on close (`MESH_CACHE_CAPACITY`) | up to ~81 MiB kept after the panel closes (assumed) | explicit `release(handle)` on preview close; capacity 1–2 |
| System fontdb kept for process life after the first `<text>` SVG | 5–30 MiB assumed, permanent | age it out or keep it in the sidecar |
| Git plugin UI polls at 45 ms and 250 ms (`GIT_POLL_MS`, `GIT_WATCH_POLL_MS`) | constant wakeups, 1–3 % of a core assumed | push events from the watcher; no UI-side poll loops |
| Quick-search 1.5 s USN loop + 6 s heartbeat; SCM service | permanent threads; resident 100–200 MiB | not adopted |
| 3D turntable `requestAnimationFrame` while enabled | up to a core while "idle-open" | off by default; stop on blur |
| PDF via WinRT in-process; PNG caches in `%TEMP%` without eviction | DLL stays loaded; disk grows | cross-platform sidecar; LRU on the cache dir |
| 1 GiB Job commit for every sidecar kind | 7× the in-use budget | per-kind: preview 256 MiB, action 64 MiB, service 128 MiB (assumed sane; measure) |
| One-shot run polls `try_wait` every 5 ms | negligible, but it is a poll | wait on the process handle with the same deadline |
| `previewerId` sent but the pack dispatches on `extension` | two previewers for one extension are ambiguous | dispatch on `previewerId`; extension list only for routing |
| Unknown manifest keys ignored by the Rust validator | 070 §5: unknown keys are an error | `deny_unknown_fields` everywhere |
| Full user token for non-sandboxed sidecars and the script worker | 070 §3: no ambient fs/net for extensions | sidecars default to the AppContainer/fd-passing broker; "full trust" is an explicit, per-extension grant |

### 3.3 Budgets, measurement, fallback

| Scenario | Budget (scode) | Method | Fallback |
|---|---|---|---|
| idle with N extensions installed | 0 MiB, 0 % | RSS of the app before/after install with no panel open (`K32GetProcessMemoryInfo` / `ps -o rss`); child list empty; `perf stat -p <pid> -- sleep 10` (Linux) / `\Process(scode)\% Processor Time` (Win) expect 0.00 | none resident by design; if a service is running, `stop_service` on panel close |
| in-use, idle-open (preview panel on a fixture) | ≤ 150 MiB, ≤ 10 % of one core | RSS delta closed vs open after 5 s; 10 s CPU sample | lower `maxBytes`/`maxTris`; kill the worker on panel close (TTL 0) |
| release after close | back to idle within TTL + 1 s | RSS at close, +35 s, +65 s; process list | explicit release of handles; ring capacity 1 |
| cold call (one-shot spawn + IPC) | ≤ 150 ms (070 §8 "cold host start") | scode-bench `ext_cold`: spawn a `ping` sidecar 100×, first/median/p95 | keep a 1-slot warm pool for the preview extension while its panel is open |
| warm call (pooled) | ≤ 20 ms round trip incl. JSON (assumed target; 070's ≤ 2 ms is for the in-proc WASM host) | scode-bench `ext_warm`, same binary, byte-equality check as `worker_bench.rs` | binary payloads (`mesh3d` style) for anything > 64 KiB |
| script call | ≤ 50 ms host overhead + script time ≤ deadline | same harness against `VeloFilesPluginHost`-style worker | lower the heap cap (16 MiB) and the deadline |
| supervisor fault paths | recovery < 2 s (as VeloFiles tests assert) | port `service/tests.rs` scenarios: crash, hang, oversize, partial frame, seq mismatch, blocked write, descendant kill | breaker pauses the extension for 30 s; UI shows "paused" |

## 4. Measured numbers in the repo (quoted) vs our estimates (assumed)

**Quoted (limits and claims; no benchmark results are committed — `examples/worker_bench.rs` only prints):**

| Number | Where |
|---|---|
| script preview/action 15 s / 30 s, 16 MiB; binary preview 20 s / 64 MiB; binary action 30 s / 4 MiB; service 5 s per request, 8 MiB per line | `docs/PLUGINS.md` limits table; `plugins.ts` (`runScriptPlugin` 15000/30000, `runSidecarAction` 30000, `runPreviewSidecar` 20000); `pool.rs` `WorkerKind::{ttl,cap}` |
| idle reclaim 30 s (preview) / 60 s (script, action), checked every 1 s; 256 requests per process; pool 8; 2 concurrent per plugin; 8 concurrent one-shot + reused; Job 32 processes / 1 GiB commit; QuickJS heap 32 MiB | `docs/PLUGINS.md`; `pool.rs` consts; `lib.rs` `Permit`; `windows.rs` `create_job`; `script_vm.rs` consts |
| 3 consecutive transport failures ⇒ 30 s pause; git retry 1 s → 30 s | `pool.rs` `finish`/`COOLDOWN`; `docs/PLUGINS.md` |
| package ≤ 512 files, ≤ 128 MiB; ≤ 1,024 selected files in the sandbox; `plugin.sig` ≤ 4 KiB | `plugin-host/src/lib.rs` consts, `selected_action`; `trust.rs` |
| smart rules: 2,000 default / 10,000 hard results, depth 16, regex limit 2 MiB, 4 concurrent scans, 120 s cancel, 512 per page | `smart-rules-core/src/query.rs` consts; `docs/PLUGINS.md` |
| preview: SVG ≤ 16 MiB, image ≤ 64 MiB (same as NSH's loader), CSV ≤ 200 rows, PDF width clamp 480–1800, 3D detail 150k/280k/600k tris | `svg.rs`, `raster.rs`, `inspect.rs`, `pdf.rs`, `file-preview-pack/src/main.rs` |
| quick-search fallback ≤ 45,000 entries/root, depth 8; service standby 20 s, light sleep 15 s; "~3–5 MB", "~5–15 MB" (**comments, unverified**) | `fallback.rs` consts; `velofiles_index_service.rs` consts + comments |
| git: debounce 320 ms / 1,400 ms max; UI poll 45 ms and 250 ms; ≤ 16 watched repos | `git-integration/src/watcher.rs`; `src/store/gitStatus.ts`; `src/store/gitWatch.ts` |
| official package sizes (x64): preview-pack 607,893 B, image-tools 537,930, git 213,439, file-hasher 119,875, scripts 2,048–2,918 B | `src/store/plugins.ts` `buildSeedCatalog` (`size`) — bundle size, irrelevant to the idle budget per the brief |
| 2 MiB rolling log; 120 ms Recycle Bin preflight budget; 60 fps scrubber; motion tokens 120/180/240/360 ms | `CHANGELOG.md:124,131,46`; `DESIGN.md` |

**Assumed (my estimates, to be measured per §3.3):** QuickJS worker 3–6 MiB + heap ≤ 32 MiB; preview sidecar 30–80 MiB at 280k tris; host mesh ring ≤ ~81 MiB after close; fontdb 5–30 MiB; WinRT PDF 5–15 MiB + ≤ 17 MiB per page; 24 MP image decode ≈ 96 MiB; archive sidecar 5–30 MiB; disk-tree arena 100–200 B/file; index service 100–200 MiB at 1–2 M files; git polls 1–3 % of a core; warm IPC ≤ 20 ms, cold spawn ≤ 150 ms; supervisor host-side < 1 MiB per active slot.

## 5. Top 5 by value per MiB

| Rank | Candidate | Why | Idle / in-use (assumed) |
|---|---|---|---|
| 1 | `plugin-process` supervision core (row 1, with 2, 6, 7) | the whole "0 MiB until used, released after close, never replay, bounded" model in ~1.2 k LOC with fault tests | 0 / < 1 MiB host |
| 2 | `smart-rules-core` (row 10) | portable pure-Rust saved-search engine with caps, cancel and paging; no OS deps | 0 / ≤ 5 MiB |
| 3 | Trust + approval receipt (rows 4, 5) | completes 070 §7 with tamper-after-consent and namespace binding for ~1.3 k LOC | 0 / < 1 MiB |
| 4 | File Preview Extension contract (rows 9, 11 + `previewers[].priority`) | tiny; defines how scode previews images/PDF/markdown/archives via extensions without any UI in the extension | 0 / ≤ 1 MiB |
| 5 | Archive browse/extract sidecar (row 15) | a real feature with idle 0 once carved out of the Windows crate | 0 / 5–30 MiB |

hc send t5g 'ext-VeloFiles: DONE 27 plugin-process 5/9/8/5'
