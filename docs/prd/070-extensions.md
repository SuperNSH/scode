# 070 — Extension model and host

| | |
|---|---|
| Status | Draft (supplemented & amended by [ARCHITECTURE-EXTENSIONS.md](../ARCHITECTURE-EXTENSIONS.md) — canonical source for classes C0–C4, viewers, services, and `.nshpkg` limits) |
| Depends on | [ADR-0005](../adr/0005-extension-runtime.md), [110-security.md](110-security.md) |
| Owns | Extension tiers, API v1, manifest, sandbox, packaging, compat path |
| Last updated | 2026-12-14 |

## 1. Job

Let third parties add commands, decorations, diagnostics, status items and small UI without giving
them the process, the disk, the network, or the ability to freeze the editor. Ship a runtime that is
boring to operate and cheap to start; design the API so a VS Code compatibility layer can be added
later without re-architecting.

## 2. Tiers

| Tier | What runs | Trust | When |
|---|---|---|---|
| **E0 Declarative** | Themes, keybindings, snippets, language packs (grammar+queries), task recipes | Data only | P0 |
| **E1 WASM** | `wasm32-wasip2` component, our host ABI | Sandboxed, capability-gated | M4 (behind flag earlier) |
| **E2 Process/JS** | Bun/Node or QuickJS process with a VS Code-compatible API | Full trust, out of process | P2 / M5 spike |
| **E3 UI (nshpkg)** | Optional first-party out-of-band TSX panel (C2-OTA) | Full host VM trust, first-party signed only, no unload ([ARCHITECTURE-EXTENSIONS.md](../ARCHITECTURE-EXTENSIONS.md) §2) | P2 |

v1 promises E0 + E1. E2 is a research spike with a written report, no compatibility promise. E3 is
designed now, shipped later.

## 3. Non-goals for v1

- Running unmodified VS Code extensions.
- Extensions that write files directly; all writes go through the host API.
- Extensions spawning arbitrary processes; only declared, user-approved executables via a future
  API.
- A marketplace service; v1 uses local files and a static JSON index over HTTPS.

## 4. Host API v1 (WASM)

Scope is deliberately small; every call is async and capability-checked.

| Namespace | Calls | Capability |
|---|---|---|
| `commands` | `register(id, handler)`, `execute(id, args)` | none (host-scoped) |
| `status` | `createItem({id, text, tooltip, command})`, `update`, `dispose` | `ui.status` |
| `decorations` | `set(owner, ranges, styleToken)`, `clear(owner)` | `editor.decorations` |
| `diagnostics` | `publish(owner, uri, items)`, `clear(owner, uri)` | `editor.diagnostics` |
| `documents` | `getText(uri, range?)`, `getVersion(uri)`, `onDidChange`, `onDidOpen/Close` | `editor.read` |
| `workspace` | `findFiles(glob, limit)`, `readTextFile(uri, max)`, `listDir(uri)` | `fs.read` (scoped roots) |
| `config` | `get(key)`, `onDidChange` (read-only for v1) | `config.read` |
| `output` | `createChannel(name)`, `append`, `show` | `ui.output` |
| `storage` | `get/set/delete(key)` (per-extension KV, 1 MB quota) | none |
| `events` | `onActivate`, `onDocumentSave`, `onCommand` | none |

Explicitly not in v1: network, process spawn, clipboard write, editor write, file write, menus.
Additions require an API version bump and a security review.

### ABI and transport

- **ABI:** wasmtime component model (WIT) generated with `bindgen!`, JSON payloads for v1
  (CBOR P1); guests target `wasm32-wasip2` but import only `scode:*` host interfaces — no
  filesystem/env/network/clock authority, empty WASI context, no preopens. Pin
  `wasmtime = =50.0.4` and re-verify the API at spike. Components only (no WAT); compile at
  install (`precompile_component`), activate by deserializing.
- Every call has a deadline (default 50 ms, `editor.read` 200 ms); host cancels and returns
  `E_TIMEOUT`.
- Extension entry: `activate(ctx)`, optional `deactivate()`; activation events from the manifest.
- Globals/state: no ambient filesystem, no env, no network, no clock beyond monotonic time;
  randomness from host.
- wasmtime config: fuel (e.g. 50M per activation, refill per call), epoch interruption for wall
  clock, memory limit 64 MB (configurable), no threads, no SIMD requirement.

### Host process (M4)

- The wasm host runs in a **separate process** (`scode-ext-host`), one per workspace window, to
  isolate panics/traps and allow hard kill.
- RPC host↔core: length-prefixed MessagePack over a Unix socket / named pipe; request ids,
  cancellation, backpressure.
- Core exposes a capability-checked facade; the host never gets raw buffer pointers.
- Crash: supervisor restarts host, marks extensions degraded, re-runs activation for enabled ones,
  drops their decorations/status items and re-registers.

## 5. Manifest (`scode.json`)

```json
{
  "id": "acme.todo-highlight",
  "name": "Todo Highlight",
  "version": "1.2.0",
  "api": "^1.0.0",
  "entry": "extension.wasm",
  "activation": ["onLanguage:rust", "onCommand:todo.scan"],
  "capabilities": {
    "editor.decorations": true,
    "editor.read": true,
    "fs.read": ["**/*.rs"],
    "config.read": ["todoHighlight.*"],
    "ui.status": true
  },
  "contributes": {
    "commands": [{ "id": "todo.scan", "title": "Todo: Scan Workspace" }],
    "configuration": { "todoHighlight.enabled": { "type": "boolean", "default": true } }
  }
}
```

Rules:
- `id` is reverse-DNS, immutable; `version` semver; `api` is a semver range against the host API.
- Capabilities are deny-by-default; unknown keys are a manifest error (no silent grants).
- Contributions (commands/keybindings/themes/snippets) are read **before** the wasm starts, so the
  palette and menus work without running third-party code.
- Activation events: `onStartup`, `onLanguage:<id>`, `onCommand:<id>`, `onFileSystem:<scheme>`,
  `onSave`, `workspaceContains:<glob>` (P1).
- `scode.json` max 64 KB; entry max 20 MB (wasm), assets max 50 MB.

## 6. Permissions UX

1. Install (file/Git/index) → show name, publisher, version, capabilities in plain language.
2. Enable → capabilities granted for that workspace (or globally, user choice).
3. First activation that exceeds a capability → hard refusal `ERR_ACCESS_DENIED` with resource;
   status item "Extension blocked".
4. Revoke: Extensions panel → per-capability toggles; revoked extension restarts without it.
5. Untrusted workspace: all extensions disabled; no activation; manifest contributions may still
   show (disabled) for discoverability.
6. Updates: capability changes require re-consent; silent permission expansion is impossible.

## 7. Packaging and distribution

- `.scx` = zstd tar containing `scode.json`, `extension.wasm`, assets, `SHA256SUMS`, and
  `signature.ed25519` over the manifest+hashes.
- Install from: local file, Git URL (build tag), static index JSON with trusted roots; signature
  verified against roots shipped with the app; revocations list supported.
- Version pinning and checksum recorded in workspace state; no auto-update in v1.
- Uninstall removes code, state, and grants; storage KV is deleted after confirmation.

## 8. Limits and budgets

| Limit | Value | Enforcement |
|---|---|---|
| Extension memory | 64 MB (default), 256 MB max | wasmtime limiter |
| Fuel per call | 50M | wasmtime |
| Call wall time | 50 ms (host), 200 ms (`editor.read`) | epoch deadline |
| Activation time | 500 ms budget; kill after 2 s | epoch |
| RPC round trip (local) | ≤ 2 ms p95 (proposed; S8) | benchmark |
| Cold host start | ≤ 150 ms (proposed; S8) | benchmark |
| Extensions enabled | 50 soft cap | UI warning |
| Decoration ranges | 10k per extension | host validation |
| Diagnostics | 5k per extension per file | host validation |

## 9. Example extension (acceptance fixture)

`todo-highlight`:
- Scan open documents on save, decorate `TODO:` comments, status item with count, command to jump to
  next TODO.
- Verifies: activation on save, `editor.read` + `editor.decorations`, config read, status, command,
  persistence across restart, permission refusal when `editor.read` revoked.
- Used in CI as the end-to-end sandbox test (E1 gate).

## 10. VS Code compatibility path (spike, no promise)

Research findings:
- RSCode runs VS Code's extension host unchanged on Bun, with the workbench ported to Rust; it costs
  a full upstream RPC layer and ~78 MiB for the host.
- Zed and Lapce choose WASM and a small API, accepting a smaller ecosystem.

Plan for M5 spike:
1. Build a Bun process that loads `vscode` API shims and the upstream extension host protocol.
2. Bridge a subset: commands, window messages, workspace.fs (read-only), languages diagnostics.
3. Measure: startup, memory, API coverage on 5 popular extensions.
4. Report; decide P2/P3. No compatibility code ships before the report.

## 11. TSX UI extensions (E3, P2)

- NSH ships signed `.nshpkg` TSX modules and a registry-stub pattern for host extension points.
- scode exposes a small set of slots: side panel, editor tab, status item, command.
- **Amended ([ARCHITECTURE-EXTENSIONS.md](../ARCHITECTURE-EXTENSIONS.md) §2):** In standalone NSH apps, `.nshpkg` runs inside the host QuickJS VM with the host's full `Access`, cannot unload without restart, and is strictly first-party signed only. Third-party isolation lives in E1/C4 (`wasmtime`).

## 12. Acceptance criteria

1. E0 themes/keybindings/snippets load with zero code execution and apply live.
2. E1 extension activates, decorates, publishes diagnostics, reads a document, and survives a host
   kill/restart in ≤ 1 s with state restored.
3. Capability refusals are deterministic and visible; no ambient fs/net exists (verified by tests).
4. An infinite loop extension is stopped by fuel/epoch; editor frame time unaffected.
5. Signature verification rejects tampered `.scx`; revocation blocks a listed version.
6. 10 extensions, 5 active, add ≤ 100 ms startup and ≤ 64 MB RSS.
7. API docs generated from WIT; example extension builds against them.

## 13. Open questions

- M4 spike verifies WIT/component-model ergonomics for extension authors; core wasm + manual ABI
  would require a new ADR and is not the plan.
- Whether `documents.onDidChange` should stream deltas or trigger a pull; deltas are cheaper but
  require ordering guarantees (TLA+ covers it).
- Storage: per-extension JSON vs SQLite KV; start with JSON + 1 MB cap.
- Host process per window vs one per app: per window isolates crash blast radius but costs memory.
