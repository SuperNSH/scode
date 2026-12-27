# scode — Extensions, On-Demand Features & Zero-Overhead Architecture

| | |
|---|---|
| Status | **Accepted — Canonical Single Source of Truth** (supersedes W88 `DECISIONS.md` & `nshpkg.md`; amends ADR-0005, ADR-0006, PRD 010/070/080/110) |
| Owner | owner (hmziq) |
| Last updated | 2026-12-24 |
| Depends on | [ADR-0003](adr/0003-rust-tsx-split.md), [ADR-0012](adr/0012-ecosystem-dependencies.md), [ADR-0013](adr/0013-shared-editor-document.md) |
| Evidence base | Verified against `scode` (`crates/`), `references/nsh` (`d972f1e`), pinned NSH v0.10.0 fork (`654a176`), and W88 per-repo surveys (`research/notes/ext-survey/*.md`) |
| As-built sync | 2026-12-24, audit v3 fix pass (`research/notes/ROOT-CORE-SUMMARY.md` §16) and follow-up F2/F3 (`master` `d3b17c4`, `534b1f7`): §2.1, §5.2, §5.4, §6.3, §6.4 and §7.2 state the merged code (`crates/scode-service`, `services/*`); the red → green evidence lives once in `research/notes/audit-v3-fix-{service,git,acp,pdf,img-archive,ext,ext-scope,svc-m10-m16-m17}.md`, the sync itself in `research/notes/audit-v3-fix-docs-tla-sync.md` |

---

## 1. Core Philosophy — Peak & Idle Optimality

VS Code (Chromium + resident Node extension host) and Zed (monolithic process + resident caches and eager subsystems) waste CPU and RAM for structural reasons, not micro-optimization misses. **scode achieves the theoretical minimum for both idle and peak CPU and memory through six architectural invariants:**

1. **Zero idle footprint.** Any installed feature that is not open uses **0 processes, 0 threads, 0 timers, 0 watchers, 0 wakeups/s, and ~0 B active RAM**.
2. **Zero background polling.** Even while a viewer or panel is open and untouched, CPU usage is **0.0%** and wakeups are **0/s**. File watching uses OS notifications (`notify`), never poll loops.
3. **Pay strictly for the visible viewport.** Memory scales with the pixels currently on screen—never with total file size, PDF page count, repository count, or background tabs. Hidden viewer tabs hold **0 bitmaps**.
4. **Zero redundant copies & zero heavy data through QuickJS.** Code edits stay native via ADR-0013 `EditorDocument`; pixels and tiles travel directly from native services into Rust `ImageSrc::rgba` without base64, JSON encoding, PNG round-trips, or JS allocations.
5. **Zero duplicate caches.** Never store the same decoded bitmap in both a service and the app. Heavy services keep zero tile caches; NSH owns only the transient leases for currently visible tiles and drops them the instant a tile scrolls out or closes.
6. **100% OS-level memory reclamation.** Heavy and untrusted parsers run in disposable OS processes whose exit returns every byte to the kernel immediately—eliminating glibc/jemalloc arena retention, crash propagation, and memory-bomb blast radius.

---

## 2. Five-Class Modular Architecture

Every optional feature fits cleanly into the class that matches its exact latency, memory, and trust profile—flexible, composable, and free of one-size-fits-all spaghetti.

| Class | Workload Profile | Examples | Where Code Lives | Idle Cost (Closed) | Active Profile & Teardown | Trust & Isolation |
|---|---|---|---|---|---|---|
| **C0 — Declarative Data** | Zero-code configuration & routing | Themes, keybindings, snippets, tree-sitter `.scm` queries, viewer MIME/magic tables | Static JSON / `.scm` packs | **0 B active, 0 threads, 0 wakeups** | KiB | Data only; zero code execution |
| **C1 — Pure In-Process Micro-Core** | Sub-ms key-path logic (`0` threads, `0` I/O, `0` timers, KiB footprint) | **Vim mode** (`scode-vim` from `nsvim/editor-core`), **Smart Rules** (`VeloFiles/smart-rules-core`) | Pure Rust crate in `crates/`, opt-in feature flag over ADR-0013 `EditorDocument` | **0 B when off**; KiB when on, **0 wakeups** | KiB; zero IPC on keystroke | Audited first-party Rust only |
| **C2 — Built-In Host Viewers & Surfaces** | Thin TSX chrome + reusable Rust surfaces | **Standard Image Viewer** (NSH `<Image>`), **Binary Info Card**, **PDF/Archive/Git tab chrome**, **`<RasterView>`** (`ImageSrc::rgba`) | App TSX behind `ViewerRegistry` + thin Rust components in `ext/scode-native` | **Registry table only; 0 threads, 0 wakeups** | Viewport textures only; hidden tabs unmount immediately; explicit cache release on close | First-party app code |
| **C3 — Disposable Out-of-Process Services** | Heavy parsers, hostile formats, multi-repo I/O, external CLIs | **`scode-pdf`** (`darkline/reader-core`), **`scode-img`** (> 24 MP tiling & PSD/RAW/TIFF/HEIC), **`scode-archive`** (ZIP), **`scode-git`** (`gitublo` + `notify`), **`scode-acp`** (`lane` wire, 0 warm pool), future `scode-ocr`, `scode-db` | **Separate Cargo workspace per service** (`services/<name>/`), resolved by one `ServiceLocator` (`services/` bundled or `<data_dir>/services/` signed download) | **0 B RAM, 0 processes, 0 threads, 0 FDs, 0 wakeups** | **1 process per open document** (viewers) or **1 per open panel** (Git/Archive); exits on close → **100% OS memory reclaim** | Inherited read-only FD + child self-sandbox (Linux `Landlock` + `seccomp-bpf` + `NO_NEW_PRIVS` + `cgroup v2`; Win Job Object + AppContainer; macOS Seatbelt). **As built:** `scode-git` runs no `git` before `open { root, trusted: true }`; `scode-acp` has no self-sandbox (it execs the user's agent CLI) — §2.1 |
| **C4 — Third-Party Sandboxed Extensions** *(M4)* | Untrusted community plugins | Linters, diagnostics, decorations, custom data previewers, document transforms | Signed `.scx` (`wasm32-wasip2` components) in lazy **`scode-ext-host`** (`wasmtime`) | **0 B RAM, 0 processes** when none enabled | Fuel + epoch wall clock + bounded linear memory; host exits when 0 active | Empty WASI ctx (zero ambient fs/net/env) + `darkline` exact-match capability algebra & inbound redaction + `VeloFiles` consent receipts |

### 2.1 Per-Service Trust Gates (as built)

| Service | Until trusted | Once trusted | Hardening that holds after trust | Evidence |
|---|---|---|---|---|
| `scode-git` | `open { root }` describes the repository with gix only (`gitVersion: null`, `trusted: false`) and **no `git` binary runs at all** (`git --version` included; a spy `git` first on `PATH` records zero invocations); `status`, `log`, `diff`, `diff_text`, `branches`, `remotes` answer `E_PERMISSION "repository not trusted"` (detail: send `open { root, trusted: true }`) | `open { root, trusted: true }` replaces the open panel; `watch` and the `status` probe never needed git | every invocation passes `-c log.showSignature=false` and `--literal-pathspecs`; a trusted open runs `git config --null --name-only --get-regexp '^filter\.'` once and arms the runner with `-c filter.<driver>.<clean\|smudge\|process>=` for every command key (sub-sections verbatim, keys with control characters refused); `gpg.program` is never run (`log.showSignature=false`); bare repositories still open. Overrides are enumerated at open, so a config written afterwards is blanked at the next open | `services/scode-git/src/service.rs:146,186`; `src/git.rs:68-79,263-284`; `research/notes/audit-v3-fix-git.md` (C1, git 2.47.3) |
| `scode-acp` | `open` without `trusted: true` → `E_PERMISSION "workspace not trusted"`, no agent spawned; `catalog` likewise | a consent receipt `{ workspace, command, args, atMs }` is written before any spawn (≤ 64, listed by `status`, cleared by `close`) | §6.4 (permission screen, process-group kill) | `research/notes/core-acp.md`; `services/scode-acp/src/service.rs` |
| `scode-pdf`, `scode-img`, `scode-archive` | no trust notion: FD-only, self-sandboxed before byte 0 (§6.3); permitted in untrusted folders (F-78) | — | — | §6.3 |

The host owns the decision (`scode_workspace::trust::TrustStore`): an untrusted `open` answer (`gitVersion: null`) is the cue to show the trust prompt and re-send `open { root, trusted: true }`.

### Verified Platform Rules on `.nshpkg` and NSH MiniApps

Direct verification of `references/nsh/docs/dev/{extensions,sandbox,embedding}.md` establishes three platform constraints:

1. **`.nshpkg` is NOT a sandbox.** An `.nshpkg` extension executes inside the host app's QuickJS VM with the app's full `Access` and may import host Rust modules directly. **Third-party code MUST NEVER be signed or loaded as `.nshpkg`.**
2. **`.nshpkg` is NOT lazy and CANNOT unload.** `Extensions.activate(api)` loads all installed packages at startup, and QuickJS cannot unload modules until restart. Shipping viewers as `.nshpkg` saves zero memory over built-in TSX behind `ViewerRegistry`.
   - **Rule:** Viewers live in **C2 behind `ViewerRegistry`**. `.nshpkg` is reserved solely as an optional future first-party channel (**C2-OTA**) if an official UI add-on ever needs out-of-band delivery between app releases—reusing the exact same `ViewerRegistry` / `HostApi` contract and strictly signed by an offline first-party root key.
3. **NSH MiniApps are dropped.** MiniApps (`AppView`) are an embedder API for native Swift/Kotlin/Rust host apps; standalone NSH TSX apps have no element to dock a second engine into IDE tabs. Third-party isolation is **C4 WASM (`wasmtime`)** only.

---

## 3. Clean Module Layout & Dependency DAG

Strict unidirectional dependencies (ADR-0003): no cyclic crates, no `nsh-*` types in core crates, and no heavy parsers in the root Cargo workspace.

```text
                       ┌──────────────────────────────────────┐
                       │  src/ (Minimal TSX Workbench Chrome) │
                       │  Dock, ViewerRegistry, Toolbars,     │
                       │  Find Bar, Skeletons (metadata only) │
                       └──────────────────┬───────────────────┘
                                          │ typed NSH bindings (zero pixels, zero full text)
                       ┌──────────────────▼───────────────────┐
                       │  ext/scode-native (Thin NSH Bridge)  │  ← ONLY crate touching nsh-core/nsh-base
                       │  • EditorDocument adapter (ADR-0013) │
                       │  • <RasterView /> (ImageSrc::rgba)   │
                       │  • ServiceBridge & image budget ctrl │
                       └───────┬──────────────────────┬───────┘
                               │                      │
         ┌─────────────────────▼──────┐    ┌──────────▼──────────────────┐
         │  crates/ (Root Workspace)  │    │  crates/scode-service       │
         │  scode-proto (leaf)        │    │  (pure Rust, 0 nsh-* deps)  │
         │  scode-doc, scode-syntax,  │    │  • scode-ipc/v1 control &   │
         │  scode-languages, scode-   │    │    binary / shm pixel plane │
         │  workspace, scode-index,   │    │  • ProcessSupervisor + reap │
         │  scode-lsp, scode-search,  │    │  • Generation & cancel      │
         │  scode-app (+ classify()), │    │  • ServiceLocator (bundled  │
         │  scode-vim (C1, optional), │    │    + signed .scsvc ready)   │
         │  scode-ext (M4: capability │    │  • PlatformSandbox trait    │
         │   algebra, receipts, WASM) │    └──────────────┬──────────────┘
         └────────────────────────────┘                   │ Local Socket + Inherited RO FD
                                                          │ (+ optional sealed shm ring)
                                           ┌──────────────▼─────────────────────────┐
                                           │  services/ (Separate Cargo Workspaces) │
                                           │  • services/scode-pdf/   (reader-core) │
                                           │  • services/scode-img/   (>24MP/exotic)│
                                           │  • services/scode-archive/ (ZIP)       │
                                           │  • services/scode-git/   (gitublo)     │
                                           │  • services/scode-acp/   (lane wire)   │
                                           └────────────────────────────────────────┘
```

### Why Every C3 Service Is Its Own Cargo Workspace
- `darkline/reader-core` relies on `[patch.crates-io]` hardening (`references/darkline/Cargo.toml:72-163`), which Cargo only applies at a workspace root. Separate workspaces keep the core `Cargo.lock` completely untouched.
- Services compile independently without stressing low-RAM build hosts (e.g., `usr1`: 11 GB RAM, no swap).
- One `ServiceLocator` resolves both **bundled sibling binaries** (`services/<id>`, 100% offline-first for core services like `scode-pdf`, `scode-archive`, `scode-git`) and **Ed25519-signed downloadable bundles** (`<data_dir>/services/<id>/<ver>/`, for heavy optional packs like `scode-ocr`, `scode-img`, `scode-db`) through the exact same supervisor and wire protocol.

---

## 4. Universal Resource Router (`scode-app::classify`)

`crates/scode-app/src/project.rs:28,128-138` currently reads up to 512 MiB of a file *before* checking for NUL bytes and rejecting binaries. Every file open (Explorer, Quick Open, CLI, OS open) must route through `scode-app::classify(path)` **before** `open_document`:

1. Open with `O_RDONLY | O_NOFOLLOW`, `fstat` regular file size, read **at most 64 KiB**.
2. Inspect magic bytes + header dimensions (`imagesize::blob_size` for raster; `%PDF-` in first 1 KiB for PDF; `PK\x03\x04` for ZIP; NUL/UTF-8 scan for text). Never trust file extensions alone.
3. Dispatch:

| Classified Kind | Handler | Text Rope Allocated? | Service Spawned? |
|---|---|---|---|
| **Text / Source** (including `.svg`) | ADR-0013 `EditorDocument` (`.svg` offers a **Preview** toggle via NSH `element::svg`) | Yes (shared) | No |
| **Standard Raster Image** (PNG, JPEG, WebP, GIF, ICO, BMP; `≤ 24 MP` & `≤ 64 MiB` on disk) | C2 Image Viewer (NSH `<Image>`) | **No** | **No** |
| **Oversized (`> 24 MP`) or Exotic Image** (PSD, RAW, TIFF, HEIC, AVIF, EXR) | Info banner (dimensions + size) → C3 `scode-img` tiled viewer | **No** | Only on confirm |
| **PDF** (`%PDF-`) | C2 PDF Chrome + `<RasterView>` + C3 `scode-pdf` | **No** | Yes (lazy, 1 per doc) |
| **Archive** (`.zip`) | C2 Archive Tree + C3 `scode-archive` | **No** | Yes (lazy, 1 per panel) |
| **Unknown Binary** | C2 Binary Info Card (size, magic, *"Open as Text"*, *"Reveal"*) | **No** | **No** |

---

## 5. Peak-Optimal Zero-Copy Pixel & Binary IPC Pipeline

### 5.1 Verified NSH Surface Selection

| NSH Surface | Verdict | Verified Basis (`references/nsh` + v0.10.0 fork) |
|---|---|---|
| **`image(ImageSrc::rgba(w, h, px))`** | **ADOPT** (C3 visual services) | Straight (non-premultiplied) RGBA8, zero-copy in `nsh-core` (`AsRef<[u8]> + Send + Sync`), `.size(Size<Points>)` for HiDPI, supported on **GTK 4, AppKit, Win32, GPUI, iOS, Android, Web, TUI** (`element/asset.rs:211`). Marked **transient** (`decoded.rs:365`, `memory.rs:341`): drops the instant its last view lease ends. **Rust-only** (`element/value.rs:544`). |
| **`<Image src="file://...">` + `element::svg`** | **ADOPT** (C2 standard images) | Off-thread decoding directly at viewport pixel buckets (`1024`/`2048`/`4096`), EXIF orientation, animated GIF/WebP streaming, built-in SVG safety limits (`MAX_BYTES = 16 MiB`, `MAX_LAYER_PIXELS = 64M`, `catch_unwind`). |
| NDJSON / base64 / `data:` / `blob:` PNG | **REJECT** | 33% base64 bloat, PNG encode/decode CPU waste, QuickJS heap & GC churn. |
| `Canvas` (`putImageData`) | **REJECT** | Unsupported (`docs/dev/canvas.md:45`). |
| `GpuView` (`wgpu`) | **REJECT** | Draws **nothing on GPUI** (`docs/dev/gpu-views.md:113`; empty arm on fork `mount.rs:394`), reads back to CPU on GTK, adds driver memory + render thread. |
| `WebView` | **REJECT** | WebKitGTK links eagerly on Linux (`docs/dev/linux.md`); no native text-selection/search integration. |

### 5.2 Unified Protocol (`scode-ipc/v1`) & Zero-Copy Pixel Handoff

All C3 services share **one framed protocol** over a local socket (`UnixStream` / Windows named pipe):

```text
+-----------------------+------------------------+-------------------------+---------------------------+
| u32 LE header_len     | u32 LE payload_len     | UTF-8 JSON header       | Optional payload          |
| (protocol cap 64 KiB) | (<= Limits.max_payload | {id, gen, op, ...}      | RGBA8 pixels / JSON of    |
|                       |  = 256 MiB by default) |                         | one field / raw bytes     |
+-----------------------+------------------------+-------------------------+---------------------------+
```

The header names its payload (`crates/scode-service/src/frame.rs`, `ipc::PAYLOAD_JSON`):

| Header | Payload | Sent by | Rule |
|---|---|---|---|
| `pixels: { mode: "inline", w, h }` | straight RGBA8, exactly `w*h*4` bytes | `scode-pdf`, `scode-img` | a pixel frame never splits: its `result` must fit the 64 KiB header, or the host gets the `E_UNSUPPORTED "reply too large"` reply below while the service stays healthy |
| `pixels: { mode: "shm", slot, len }` + a sealed `memfd` over `SCM_RIGHTS` | empty | `scode-pdf`, `scode-img` | as above; the received fd is close-on-exec (rule 9 below) |
| `payload_json: "params"` (request) | the request's `params` as UTF-8 JSON; the key is absent from the header | host (`Supervisor::request`) | used only when the header would not fit; `max_payload` |
| `payload_json: "result"` (ok reply) | the reply's `result` as UTF-8 JSON | `child::run` / `child::run_concurrent` | as above |
| no `pixels`, no `payload_json` (e.g. `scode-archive` `read`, `extract`) | raw bytes | service | `max_payload` |
| none, **notice** (service → host, no `id`/`ok`): `{"id","gen","started":true}` or `{"notice":"pgid"\|"pgid_clear","pgid":N}` | — | service (`child::run*` / `Dispatch::set_notices`) | not a reply: the host classifies them with `ipc::as_notice` (`Started`, `Pgid`, `PgidClear`) and `Channel::recv_reply()` skips all three (rules 3 and 10) |
| none | — | everyone | `payload_len = 0` |

- **Visual services** (`scode-pdf`, `scode-img`) support two interchangeable zero-JS pixel modes under the same header contract:
  1. **Direct socket binary payload (baseline):** Reader thread reads straight RGBA8 directly into a single `Vec<u8>` → `ImageSrc::rgba` (zero base64, zero QuickJS, zero unsafe).
  2. **Sealed shared-memory viewport ring (zero-copy peak optimization):** Because `ImageSrc::rgba` accepts any `AsRef<[u8]> + Send + Sync`, the header may reference an immutable read-only sealed `memfd` / `shm` / `CreateFileMapping` slot (`"shm": { "slot", "len" }`) written once by the service and handed directly to `ImageSrc::rgba` with **zero user-space byte copies**.
- **Eliminating backend copies (GTK fork patch):** On macOS, opaque `ImageSrc::rgba` is already zero-copy via `CGDataProvider` (`nsh-platform-apple/src/rgba.rs:34-59`). On Linux GTK, `nsh-platform-linux/src/image.rs` (`from_rgba`) currently calls `rgba.to_vec()` before constructing `gdk::MemoryTexture`—carry a small NSH fork patch wrapping the shared `ImageData` directly with `glib::Bytes::from_owned`, eliminating that full-frame copy (and matching macOS's single backing store + GPU texture).
- **Mandatory safety & cancellation invariants:**
  1. Validate `w > 0 && h > 0 && (w as u64) * (h as u64) * 4 == payload_len as u64` *before* calling `ImageSrc::rgba` (which panics on mismatch).
  2. **Alpha contract:** `ImageSrc::rgba` expects **straight** RGBA8. `darkline`'s `Document::render` returns straight RGBA8 whereas `render_into` returns premultiplied (`darkline.md` §3.1). Always render onto an opaque page background and assert straight alpha.
  3. **Monotonic `gen` cancellation:** Every zoom, resize, or document change bumps `gen`. Stale replies (`reply.gen < current_gen`) drop immediately on the reader thread before touching the UI; active renders receive `cancel(gen)` to unwind `StopRender`.
  4. **Panic containment:** Services wrap command dispatch in `catch_unwind` (OwlCommander `Bridge` pattern) to return a structured error with the same request `id`.
- **Protocol rules as built** (`crates/scode-service/src/{frame,wire,child,supervisor,channel,cgroup}.rs`; red → green evidence in `research/notes/audit-v3-fix-service.md`):
  1. **The 64 KiB header cap is a codec limit, not a reply budget.** `Frame::with_json_field(header, "params" | "result", limits)` keeps a header that fits whole with an empty payload and otherwise moves that one field into the frame payload (`ipc::PAYLOAD_JSON`, cap `Limits.max_payload` = 256 MiB); `Frame::reassemble` puts it back before dispatch / delivery. Services need no per-service header budget. A header that carries `pixels` never splits: an oversized one is `E_PARSE` ("header_len N exceeds 65536").
  2. **Error replies keep their code and the first 4 KiB of `message` / 16 KiB of `detail`** (`ipc::MAX_ERROR_MESSAGE`, `ipc::MAX_ERROR_DETAIL`, `WireError::capped`). A reply that still cannot be encoded (nothing has been written yet) is replaced by `{"ok":false,"error":{"code":"E_UNSUPPORTED","message":"reply too large","detail":"<original code>: <first 256 bytes> (<encode error>)"}}` with the same `id`/`gen`; the service stays up.
  3. **`started` notice and the deadline.** Both child loops write `{"id","gen","started":true}` right before dispatching a request; the reader thread marks the waiter and the request's wall deadline is `timeout` counted from that notice, so time queued behind earlier requests of the same service is not counted (a service that never announces is timed from the write, as before). A host or test that reads frames itself skips every notice with `Channel::recv_reply()`.
  4. **Cancel is a host act answered by the service's loop, never a request to its worker.** `ServiceHandle::bump_gen()` advances `gen` and releases every older waiter at once with `E_CANCELLED "superseded by generation bump"`; the `cancel { gen }` notice is written with `try_send_frame`, which never blocks (dropped when the socket is full or another write is in progress, harmless because the reader drops stale replies anyway; only a broken socket faults). In `child::run_concurrent` the main thread answers `{ cancelled }` and fires the worker's `CancelHook`; `child::run` (synchronous) answers it after the current request. Stale replies (`reply.gen < gen`) are dropped on the reader thread.
     **Scoped cancel (M16, as built).** A request header may carry an optional string `scope` (`{"id":7,"gen":3,"op":"find","params":{…},"scope":"search"}`; absent = today's bytes, `scope` always in the header even when `params` rides in the payload; a non-string `scope` is `E_PARSE "request header: …"`). `ServiceHandle::cancel_scope(&str) -> bool` writes `cancel { gen, scope }` the same best-effort way and **bumps nothing**; waiters stay registered until the service answers. In `run_concurrent` it fires exactly the registrations whose scope matches: a *queued* request of that scope is answered `E_CANCELLED "cancelled before start: <scope>"` without being dispatched, a *running* one through its `CancelToken` (`hook.request_token(id)` or `hook.track_scoped(gen, scope, …)`; what "cancelled" means for the work is the dispatch's); requests of other scopes — queued or running — are untouched, and a later request of the same scope under the same generation is served. Reply `{ "cancelled": n }`, `n` = jobs fired: the registrations one request made (on arrival and by the dispatch's `track`) count once, a registration made while no request was running counts on its own. `false` from `cancel_scope` means the notice was dropped and the scoped work simply completes. The unscoped cancel (`{ "gen" }`) is unchanged (every registration of generations ≤ gen, all scopes; the host must `bump_gen` before its next request). `Supervisor::request_scoped(handle, op, params, scope, timeout)` issues a scoped request. Compatibility: old host + new service = no `scope`, identical to today; new host + *old* service = the old loop ignores `scope` and over-cancels that generation (never an error) — in-tree services ship with the host; `child::run` does not process scoped cancels.
  5. **Host-side failures never quarantine a key.** If the reader or timer thread cannot start, `spawn()` takes the service back: the child is killed and reaped, the key stays free, the caller gets `E_IO "start reader/timer thread …"`. A request that cannot be framed (an `Op::Custom` name over 64 KiB) is `E_PARSE` to the caller and is not sent. A request that slips past a `close()` is answered `E_CANCELLED "service closed"`, never a write fault.
  6. **EINTR is retried** on `poll`, `sendmsg`, `recvmsg` and the wake pipe (rustix does not).
  7. **Quarantine identity.** The key is `dev:ino` of the document fd unless `Launch::with_identity` names one (e.g. a package hash); a fresh memfd under the same identity hits the same quarantine (`E_PERMISSION`), another identity is another key.
  8. **Memory limit without `RLIMIT_AS`.** `Supervisor::new` probes `systemd-run --user --scope --quiet --collect -- /bin/true` once (≤ 5 s); every spawn is then wrapped as `systemd-run --user --scope --quiet --collect --unit scode-<id>-<pid>-<n> -p MemoryMax=N -- <service> …` (same process group, fds 0/1/2 and exit status; only `XDG_RUNTIME_DIR`/`DBUS_SESSION_BUS_ADDRESS` forwarded). `MemoryLimitStatus` is `Applied("systemd-run --user --scope MemoryMax=N")` or `MemtagOnly(reason)` — the child's `memtag` counting allocator is the fallback — and a missing wrapper never refuses a spawn.
  9. **Close-on-exec invariant (M10, owner option 1 — resolved, `research/notes/core-audit-v3-BLOCKER.md`).** No `pre_exec`/`close_range` (that needs `unsafe`): every fd the host opens is `O_CLOEXEC`/`SOCK_CLOEXEC`, and every fd a service hands over with `SCM_RIGHTS` (the sealed `memfd` of a `shm` reply) is received with `MSG_CMSG_CLOEXEC`, so nothing the host holds leaks into a service it spawns later. Pinned by `crates/scode-service/tests/fd_inheritance.rs`: a service reads `/proc/self/fd` first thing and sees exactly `0 → document`, `1 → socket`, `2 → /dev/null` — with a live sibling service, eight kinds of host fds and the `systemd-run --scope` wrapper — while the control (a file opened without `O_CLOEXEC`) shows up as `4 → …/leak.txt`. The invariant is the host's to keep (`scode-app`: memfd documents through `MemfdOptions::new()`, which defaults to cloexec).
  10. **Process-group notices (M17, as built).** A service that spawns process groups of its own reports them on the reply stream: `{"notice":"pgid","pgid":N}` right after the spawn, `{"notice":"pgid_clear","pgid":N}` when the group is gone (`child::Notices` — `Clone + Send + Sync`, handed to the dispatch by `run_concurrent` through `Dispatch::set_notices`, a no-op by default; queued from any thread, written in order before pending replies; `child::run` never hands out notices). `scode-acp` is the sender: every agent group (a turn's CLI, a `catalog` probe). A sandboxed service cannot create groups at all (`setpgid`/`setsid` denied since M11). **What the host does** (`Supervisor` reader, the reference behaviour): on `pgid`, register the group **iff** a member descends from the service process (its leader while it exists, else any surviving member); ignore `0`, `1`, the service's own group, the host's own group and every non-descendant, whatever their ancestry; on `pgid_clear`, forget it. `SIGKILL` (`killpg` through safe rustix) goes to every registered group wherever the service's own group is killed — `close()`, every fault (non-zero exit, protocol violation, reader panic, request deadline, a `SIGKILL` from outside), the hidden-tab timer, the supervisor's drop — and once more after the reap, where the list is dropped so a stale `close()` can never hit a recycled pid. Compatibility: old service + new host = no notices, today's behaviour; **new service + old host = the old reader faults the service** ("unparseable reply header") — host and services ship together. Limits: a group whose leader was reparented before the notice was processed cannot be verified and is left untracked; between a group's natural death and the host's kill a recycled pid could in theory be hit — `pgid_clear` is how a service closes that window.

### 5.3 Host-Owned Rust Component (`<RasterView />` in `ext/scode-native`)

- Exposes a thin `#[component] RasterView` via `#[native_module]`, owning a Rust `Signal<Option<ImageSrc>>` per visible page or tile slot.
- **Viewport-only tiling (minimizes both peak RAM and render CPU):**
  - Pages `≤ 2 Mpx` (e.g., Letter @ 100%–200%): single whole-page bitmap (darkline renders directly without recording a display list).
  - Pages `> 2 Mpx` (deep zoom): `512×512` device-pixel-snapped tiles covering **strictly the visible viewport** (small tiles keep scratch buffers tiny and cancel cleanly on fast pan/zoom).
  - **0% overscan at 4K / high-DPI** and **0 bitmap/tile cache in `scode-pdf`** (only bounded display lists + glyph cache live in the service while a page is visible).
- **120 Hz Rust-side text selection, search highlights & accessibility:**
  - `<RasterView>` fetches lightweight per-page text geometry only for visible pages, runs drag hit-testing and paints translucent highlight/selection quads natively in Rust (**0 JS, 0 IPC per mousemove, 0 bitmap re-renders**), and exposes visible page text as its accessible label.

---

### 5.4 Service Reply Contracts as Built (archive, image, PDF)

Evidence: `research/notes/audit-v3-fix-img-archive.md` (archive H10, M21–M23, H3; img H11, H3) and `research/notes/audit-v3-fix-pdf.md` (H12–H14, H3, M26–M30); constants cited from each service's `src/`. Over the 64 KiB header cap a reply rides in the frame payload (§5.2 rule 1); the bounds below are policy, not protocol.

**`scode-archive`** (`services/scode-archive/src/{caps,listing,service}.rs`)

| op | params | result | Bound |
|---|---|---|---|
| `open` | `{}` | `{ entries, comment?, commentTruncated, truncated, open_bytes_read }` | `MAX_ENTRIES = 100 000` entries, `MAX_FOLDERS = 2 000 000` directories (refused at open), `MAX_ARCHIVE = 16 GiB`, comment ≤ 64 KiB |
| `list` | `{ path?, offset?, limit? = 500 (≤ 5 000) }` | `{ path, total, offset, len, eof, entries: [{ path, isDir, size, compressed, method, mtime?, crc32 }] }` | pages slice the flat sorted index (skip/take): `Listing` is `order: Vec<u32>` + `folders` + `names` + `files`, built in one pass with no per-segment tree; 200 001 nodes (100 entries × 2 001 folders) index to ≤ 32 MiB for 0.8 MiB of names (`Listing::heap_bytes()`) |
| `tree` | `{ path? }` | `{ path, name, nodes, truncated, directories: [path] }` (depth-first, flat; nesting of any depth answers) | stops while building at `MAX_TREE_NODES = 100 000` directories or `REPLY_BUDGET = 8 MiB` of JSON → `truncated: true` |
| `read` | `{ path, offset?, len? = 64 KiB (≤ 16 MiB) }` | `{ path, total, offset, len, eof }` + the bytes in the payload | `MAX_ENTRY_SIZE = 256 MiB` declared, `MAX_TOTAL_DECOMPRESSED = 1 GiB` per open; the inflate position is kept across sequential reads; no running-ratio refusal (a file starting with megabytes of zeros reads); a truncated deflate stream is `E_PARSE`; a file `a` beside a folder `a/` is readable |

**`scode-img`** (`services/scode-img/src/{header,tiles,main}.rs`)

| op | params | result | Bound |
|---|---|---|---|
| `open` | `{}` | header-only info (format, dimensions, orientation) | `header::inspect` refuses a dimension above `MAX_DIMENSION = 2^31 − 1` with `E_PARSE "dimensions beyond 2^31-1"` before any tile work (a PNG header claiming 4 294 967 280×1 answers in 2.8 ms; before: the tile plan exhausted itself on the claimed size) |
| `tiles` | `{ scale, viewport? }` | `{ tiles, truncated, scale, scaledWidth, scaledHeight }` | `tiles::plan` iterates the viewport's tile range only and stops at `MAX_TILES = 16 384` (`truncated: true`); a 60 000×60 000 image at scale 1 plans 13 924 tiles (118×118) and arrives whole in one 523 KB frame (before: cut near 1 770 tiles by the header budget) |
| `tile` | `{ … }` | RGBA8 pixels, `inline` or `shm` (§5.2) | decoded cap + `memtag` watchdog |

**`scode-pdf`** (`services/scode-pdf/src/{open,text,search,render,memory,export}.rs`)

| op | params | result | Bound |
|---|---|---|---|
| `open` | `{ password? }` | `{ pageCount, pages: [{w, h}…], exactSizes, outline, outlineTruncated, encrypted, wasEncrypted, passwordRejected?, info, repairs }` | no password for an encrypted document → `encrypted: true`, `pageCount: null`, no pages; a wrong one → `encrypted: true, passwordRejected: true`; the right one → `encrypted: false, wasEncrypted: true`; a document no password opens → `E_UNSUPPORTED` ("cannot decrypt"). `exactSizes: true` up to `SIZES_EXACT_MAX_PAGES = 20 000` pages (every page read), above it the estimate with `exactSizes: false` |
| `text` | `{ page, offset? }` | `{ page, size, offset, chars, total, next, truncated }` | `CHARS_PER_REPLY = 2 000` characters a reply; a page cut at `MAX_TEXT_GLYPHS = 200 000` glyphs says `truncated: true` |
| `layout` / `select` | `{ page, rect? }` | words/lines (or reading-order text) with `truncated` / `textTruncated` | `LAYOUT_MAX_ITEMS = 20 000` items (`truncated`), engine cut (`textTruncated`); `select` text ≤ `SELECT_MAX_BYTES = 512 KiB` |
| `find` | `{ query, case?, regex?, max?, cursor? }` | `{ total, found, truncated, matches: [{ page, range: [start, end], rects: [[x0, y0, x1, y1]…], preview, previewCut }], offset, next, ms }` | `range` is the **caret** range (`chars[range] == needle`, accents before the match included); `rects` are the highlight quads (one `resolve_matches` per page per reply); `previewCut: true` when the preview was cut at `PREVIEW_CHARS = 200` (a `.+` match no longer previews a page); a cursor past the end, or one sent with other options than the session's, is `E_PARSE`; the session keeps `case`/`regex` |
| `render` | `{ page, scale, tile?, shm? }` | RGBA8, `inline` or `shm` | a whole page whose RGBA8 exceeds `MAX_RENDER_BYTES = 128 MiB` is refused `E_PARSE "… ask for tiles"` before anything is rendered (1 200 pt page at scale 7 = 269 MiB: peak +0 MiB) |
| `export` | `{ pages?, format?, cursor? }` | Markdown or plain text pages of `CHUNK_BYTES = 512 KiB` | no `pages` over 20 000 pages → `E_PARSE` at once (before: 4.4 s converting 20 001 pages) |
| `cancel` | `{ gen }` | loop-level (§5.2 rule 4) | honoured inside text extraction: `E_CANCELLED` 2 ms after the cancel (before: the whole 450 000-character page, 1 591 ms) |

**PDF memory discipline — three backstops** (`services/scode-pdf/src/memory.rs`, `reader-core/src/memtag.rs`): (1) decoded-stream cap `MAX_DECODED_BYTES = 256 MiB` (half the live cap; reader-core's default was 1 GiB); (2) live cap `CAP_BYTES = 512 MiB` — past it `release_caches()` and the document's `trim_text()` run *before* the `E_CANCELLED "memory cap"` refusal, so the next ask starts clean (before: five refusals in a row until `close`); (3) allocator hard cap `HARD_CAP_BYTES = 1 GiB` (`memtag::set_hard_cap`: past it every allocation returns null, so a loop that never reads its cancel token aborts the service, which the host quarantines, instead of taking the machine). Engine caps that keep a hostile page under them: `MAX_GLYPHS_PER_RUN = 16 384` (a 2 M-glyph `Tj`: +531 → +60 MiB), `MAX_PATH_ELEMENTS = 1 000 000` (+736 → +148 MiB), `GLYPH_UNITS = 32`, neighbour-only joins `JOIN_NEIGHBOURS = 6` / `JOIN_BASELINES = 6` / `BLOCK_LINES = 64` (+578 → +7 MiB, 38 ms). A real page that hits a cap gets `truncated: true` or `exactSizes: false`, never an error.

---

## 6. Lifecycle, Tab Visibility & OS Sandboxing

### 6.1 Zero-Idle & Hidden-Tab Lifecycle

Code editor tabs stay mounted in `DockArea` for instant undo (PRD 080 §2). **Viewer tabs never stay mounted when hidden:**

| Lifecycle Event | Action | Runtime Cost |
|---|---|---|
| **App start** | Register C2 viewers in `ViewerRegistry`. Configure NSH image budget to a lean ceiling (verified in W89 Spike S10 so icons never thrash while large viewer images never linger) and small encoded cache (`4 MiB`). | **0 services, 0 reaper threads, 0 timers, 0 wakeups** |
| **First open** | `classify(path)` → spawn C3 service only if required. | 1 child + 1 blocked reader thread |
| **Visible, idle** | Nothing scheduled; zero poll loops. | **0.0% CPU, 0 wakeups/s** |
| **Tab hidden** | Unmount `<RasterView>` **immediately** (NSH `insert_transient` drops textures instantly). Arm one single-shot **30 s** timer; if still hidden, stop service while TSX keeps `{path, page, scrollOffset, zoom, query}` (~200 B). | **~0 B RAM, 0% CPU** |
| **Tab shown again** | Respawn service, reopen doc (`reader-core` xref parse is milliseconds), restore viewport. | Instant resume |
| **Tab closed** | Unmount view → close socket → child exits on EOF → `killpg` + reap if still alive after 250 ms (reported process groups, §5.2 rule 10, are killed with it). On last C2 image tab close, call `nsh_core::image::budget().clear()` (triggers `malloc_trim(0)` / `malloc_zone_pressure_relief`). Reaper exits when active service count reaches 0. | **0 processes; 100% OS reclaim** |
| **Crash / OOM / timeout** | Never silently replay (VeloFiles rule); quarantine invocation (darkline sticky-fault rule): `fault()` answers every waiter once, kills the process group and keeps the key `Quarantined` until `release_quarantine` (key = document `dev:ino` or an explicit identity, §5.2 rule 7); render inline *"Viewer stopped — [Reload]"* banner. | Core IDE unaffected |

### 6.2 Process Cardinality
- **Pure viewers (`scode-pdf`, `scode-img`):** **1 process per open visible document** — guarantees complete kernel memory reclamation per tab close, strict single-FD isolation, and single-tab crash containment.
- **Panel services (`scode-git`, `scode-archive`, `scode-acp`):** **1 process per open panel**, torn down on panel close (`scode-git` uses `notify` with 300 ms debounce and runs no `git` until trusted, §2.1; `scode-acp` keeps **0 warm agents** — 3 threads while a panel is open, a turn on the parked worker, §6.4).

### 6.3 OS Sandboxing (FD-Only + Self-Restriction)

Pure viewers execute **no workspace code** and receive **only one read-only file descriptor**, making them safe even inside untrusted folders (amending F-78).

| Layer | Linux (Batch 1) | macOS (Batch 1b) | Windows (Batch 2) |
|---|---|---|---|
| **File authority** | Parent opens `O_RDONLY \| O_NOFOLLOW`, passes FD as child `stdin` + local socket as `stdout` (child gets **no filesystem path**). | Same | Inherited read-only handle + named pipe |
| **Self-sandbox (before parsing byte 0)** | `PR_SET_NO_NEW_PRIVS`, empty **Landlock** ruleset (font dirs only by explicit grant: the default `SandboxPolicy` names none; hosts spawning `scode-pdf`/`scode-img` pass `SandboxPolicy::with_font_dirs(default_font_dirs())`), **Landlock `Scope::AbstractUnixSocket + Signal`** (ABI 6), **seccomp-bpf** denying `socket`/`connect`/`execve`/`fork`/`setpgid`, signals and `prlimit64` to anything but self, and metadata writes (`chmod`/`chown`/`utime`/`xattr`/`truncate`); every entry under its x32 twin | Seatbelt profile | AppContainer / restricted token |
| **Memory-bomb protection** | **Never use `RLIMIT_AS`** (breaks `mmap`, which darkline uses for PDFs > 4 MiB). As built: a **systemd user scope with `MemoryMax`** per service (`systemd-run --user --scope`, §5.2 rule 8; `MemtagOnly` fallback) + darkline's **`memtag` counting allocator** inside the child; `scode-pdf` adds its three backstops (§5.4) | `memtag` allocator + Mach footprint watchdog | Job Object memory limit + `memtag` |
| **Orphan prevention** | Socket EOF exit + own process group (`setpgid`/`killpg`) + `pidfd`. *(Never set `PR_SET_PDEATHSIG` from a transient/tokio blocking thread—it fires on calling-thread exit.)* **Close-on-exec invariant:** every fd the host opens or receives is `CLOEXEC`, so a service inherits only fds 0–2 (§5.2 rule 9). **Reported groups:** process groups a service spawns (`pgid` notices, §5.2 rule 10) are `SIGKILL`ed wherever the service's own group is — close, fault, deadline, hidden timer, drop — so an agent CLI never outlives a `SIGKILL`ed `scode-acp` | Socket EOF + `kqueue` parent-death watcher + `killpg` | Job Object `KILL_ON_JOB_CLOSE` |
| **Runaway protection** | Per-request wall deadline in `scode-service` (counted from the `started` notice, §5.2 rule 3) → kill process group + sticky quarantine until `release_quarantine` | Same | Same |

**`scode-acp` is the exception** (recorded decision, `research/notes/core-acp.md` §No self-sandbox): the viewer sandbox is inherited across `exec`, and the agents panel's whole job is `execve` of a user-chosen CLI that needs the network, the home directory and the workspace. It runs **unsandboxed** (`Launch::new_unsandboxed`) behind the trust gate (§2.1), the host supervisor's process group and deadline, the permission screen and redaction (§6.4). **C4 extensions** (`scode-ext-host`) apply the same Linux self-sandbox (empty Landlock ruleset, `--sandbox` argv) *and* the capability layer — grants, redaction, receipts and, as built since F3, consent `scope` enforcement (§6.4).

### 6.4 Panel Services as Built — Agents (`scode-acp`) and the Extension Host (`scode-ext-host`)

**ACP turn protocol** (`services/scode-acp/src/{service,turn}.rs`; the host must follow a turn with `events`; evidence `research/notes/audit-v3-fix-acp.md` H6, H7, H8, M17–M20):

| op | Before (serial loop) | As built (`child::run_concurrent`) |
|---|---|---|
| `prompt { text }` | blocked until the turn's first interruption or its end | returns at once `{ status: "running", turn, events, dropped, next? }`; `Err` only for synchronous refusals (`E_PARSE`, `E_CONFLICT "a turn is already running"`) |
| `events { cursor? }` | `{ turn, events, next?, dropped }` | a turn reply `{ status, turn, events, dropped, next?, request?, reason?, stopReason?, usage?, error? }`; without `cursor`: the events after the last delivered one; `cursor: 0`: from the start of the turn |
| `permission { turn, requestId, optionId }`, `answer { turn, requestId, value }` | blocked until the next interruption or the end | queue the decision and return at once (the reply may still show the request; `events` reflects the applied state) |
| `cancel` | a service op replying `{ status, turn, events, next?, ms }` | the service **loop** answers `{ cancelled }`; the host cancels with `ServiceHandle::bump_gen()` (writes `cancel { gen }`), which fires the turn's canceller: the agent's process group gets `SIGINT`, `SIGKILL` after `KILL_GRACE`, and `events` under the new generation reports `cancelled`. An explicit `request(Op::Cancel, { gen })` at the current generation cancels that generation for good — bump before the next request. (Scoped cancels, §5.2 rule 4, are not used by acp: its canceller is registered per generation, `track`.) |
| error turn | `prompt`/`permission`/`answer` returned `Err(ScodeError)` | the reply is `Ok` with `status: "error"` and `error: { code, message, detail }` (message ≤ 1 KiB + a 2 KiB tail) |
| threads | 2 while a panel is open with no turn | 3: the loop, its parked worker, the parked turn worker. A turn runs until the agent answers, the host cancels or the panel closes; no request deadline bounds it |

**Permission screen** (`services/scode-acp/src/permission.rs`, `evaluate` → `decide`; first match wins):

| # | Condition | Verdict |
|---|---|---|
| 1 | protected-home scan (`find ~`, `rg ~/Documents`, `ls $HOME`, …) | **Deny** |
| 2 | **no target at all** (`toolCall.locations[]` and the legacy `path` empty) | **Ask** — even read-only, even under `autoApprove` |
| 3 | a target resolves outside the roots or cannot be placed (`permission::resolve`: existing components canonicalised, `..` folded *after* symlinks, a missing tail kept lexical; a dangling link or a loop is unresolvable) | **Deny** without asking; **every** location is checked |
| 4 | read-only (`toolCall.kind ∈ {read, search, think}` or a read-only fs tool name) | **Allow** |
| 5 | `kind = execute`, or a `command`/`cmd` key at any depth of `rawInput` | **Ask** (never auto-approved) |
| 6 | anything else inside | **Ask**, or Allow under `autoApprove` |

`Ask` interrupts with the agent's own `{ optionId, name, kind }` list; the approval prompt carries every target, a bounded `rawInput` and a bounded diff (`targets`, `rawInput`, `diff`/`patch`). `plan` updates become `plan` events. While a request is open, agent updates are applied, further requests are queued and decided in turn (`TurnDriver::open`/`answered`), unknown requests get `-32601` and unknown notifications are ignored; non-JSON lines and broken envelopes stay violations. `session/load` without `sessionId` keeps the requested id; a refused or malformed load falls back once to `session/new`; load-time updates are not replayed. `close` is kill-first and bounded (SIGINT → `KILL_GRACE` → SIGKILL → settle; a worker stuck writing a 200 KiB prompt to a deaf agent is detached, never joined unbounded: 2.0 s). The agent runs in its own process group (`process_group(0)`), killed on every service path; since F2 (`fix/svc-m10-m16-m17`, 2026-12-24) the service also **reports the group to the host** (`{"notice":"pgid","pgid":N}` right after the spawn, `pgid_clear` once the turn or the `catalog` probe is done, §5.2 rule 10), so when the service itself is `SIGKILL`ed, hits a request deadline or is dropped, the supervisor kills the agent group too — 0 survivors in every path (`services/scode-acp/tests/pgid_notice.rs`). Residual: step 4 trusts the kind, so a read-only `kind` carrying a `command` is allowed (`research/notes/audit-v3-fix-docs-tla-sync.md`, follow-ups).

**Extension host** (`services/scode-ext-host/src/{service,epoch}.rs`, `crates/scode-ext/src/{receipt,wasm/mod}.rs`; evidence `research/notes/audit-v3-fix-ext.md`):

| Topic | As built |
|---|---|
| Consent receipts | every receipt names `digest = sha256:<hex>` of `manifest \|\| component` (the signed bytes); a re-consent of the *same bytes* replaces the older receipt, other bytes under the same name and version are kept beside it; `install`'s reply carries `digest`; `grants_for`/`capabilities_for` are keyed by it. A re-install validates the new receipt (name, version, digest, scope, line length) in a scratch log *before* removing the working version |
| Instantiation budget | `scode_ext::wasm::INSTANTIATION_EPOCH_TICKS` no longer exists: the install trial and `activate` run under the store's epoch deadline (the activation budget, 500 ms) with a wall check after `instantiate` returns `epoch` when it overran without a ticker (5.19 s hang → 559 ms `E_TIMEOUT`); `INSTANTIATION_FUEL` still bounds a tight loop (47–73 ms) |
| Document sync | a 1 MiB `document { text }` arrives in **one frame** (the text rides in the payload, §5.2 rule 1; 70–120 ms; was ≥ 33 × 32 KiB chunks); `more: true` chunking stays as the compatible path |
| Store memory | `MemoryLimiter` counts **every** memory of the store against `memory_pages` (64 MiB); ≤ `MAX_MEMORIES_PER_INSTANCE = 64`; a refused creation is a `memory` fault (`E_PERMISSION`) |
| Cancelled broadcast | `event` to `*` checks cancellation before every target: the extensions not yet visited go to `skipped` (their instance untouched), the one in flight gets `E_CANCELLED`; since F3 the reply also carries `skippedReasons` (below) |
| Idle exit | the ticker exits 0 only once `serving == 0` **and** `REPLY_GRACE = 100 ms` passed since the last answer, so the reply is always written |
| Guest error strings | a guest `err` from `call` or `activate` is kept up to `MAX_GUEST_ERROR_BYTES = 16 KiB` on a character boundary: `call` → `E_PARSE "extension refused <op>: …"` with detail `guest error string cut at <kept> of <real> bytes`; `activate` → the sticky `protocol` fault with the same note (was: the whole string, bounded only by the 64 MiB memory cap; a 102 400-byte `err` now reaches the host as 16 408 bytes) |
| Consent `scope` | **enforced** since F3 (`crates/scode-ext/src/scope.rs`, `services/scode-ext-host/src/service.rs`; `research/notes/audit-v3-fix-ext-scope.md`) — grammar, requests and refusals below |

**Consent scope enforcement** (as built, F3):

| scope | meaning | checked against |
|---|---|---|
| `global` | unrestricted (`Scope::parse("")` is accepted for callers without a scope; a receipt must still name one) | nothing |
| `workspace:<id>` | one workspace; `<id>` = 1..=256 bytes without control or whitespace (`MAX_WORKSPACE_ID_BYTES`) | the `workspaceId` of the request and of the pushed document |
| `roots:<pattern>,<pattern>…` | local documents whose normalised path matches any pattern; the whole scope ≤ `MAX_SCOPE_BYTES = 1024`, a document path ≤ `MAX_PATH_BYTES = 4096` | the uri of the pushed document, **at `editor.read` only** |

Pattern grammar (`RootPattern`): POSIX path over `/`-separated segments, lexically normalised like the document path (`//`, `.`, `..` resolved; leading `/` kept, trailing one dropped). `*` = a run inside one segment (never `/`), `?` = exactly one character, a segment that is exactly `**` = any number of segments including none (`**` glued to other characters is a `*` run); a pattern without `*`/`?` is a directory covering itself and everything under it (`/proj` covers `/proj/a.rs`, not `/project/x.rs`); case-sensitive. A document path is `file:///p` or `file://localhost/p` (authority case-insensitive), percent-decoded and normalised; an escape that is not valid UTF-8, a control character, a path over 4096 bytes, or any other scheme (`untitled:`, `https:`, a bare path) is never covered. Matching never touches the filesystem: `..` escapes are refused lexically. Pure linear walk (two cursors, backtracking only to the last `**`, one allocation per check): 3 adversarial ≤ 1 KiB patterns over 4 KiB paths in 1.43 ms (debug); a 512-case property test against a brute-force reference.

Requests (all additions optional and additive): `install { id?, grants?, scope, source, workspaceId? }`, `call { id, op, params, workspaceId? }`, `event { id: "x" | "*", event, workspaceId? }`, `document { doc?, text, more?, workspaceId? }` (the first chunk carries `workspaceId`; a later chunk may repeat it, a different one is `E_CONFLICT`). Unknown parameters stay `E_PARSE` (`activate`, `deactivate`, `close` take no `workspaceId`).

| where | rule | refusal |
|---|---|---|
| `install` | `scope` must parse (after the package is consumed, before anything is compiled or replaced); `workspace:<id>` needs `workspaceId == <id>` | `E_PARSE "receipt scope invalid"` (detail: the reason); `E_PERMISSION "scope workspace:<id> needs workspaceId <id>, the install names none\|<x>"` |
| `document` | **never refused for scope** — one snapshot serves every extension, so refusing would let a `roots:` extension block a global one; reads fail per extension instead | — |
| `call` | `workspace:<id>` needs `workspaceId == <id>` before the guest runs; `roots:` never gates `call`/`event` (they are not about a document) | `E_PERMISSION "scope workspace:<id> needs workspaceId <id>, the call names none\|<x>"` |
| `call` with `op = "editor.read"` | the host's `editor-read` answer for the snapshot: `roots:` against its uri, `workspace:<id>` against its `workspaceId` (absent = unknown) | the guest gets `denied: scope <scope> does not cover <uri>` / `denied: scope workspace:<id> requires workspaceId <id>, the document carries none\|<x>`; the reply is `E_PERMISSION "editor.read outside the granted scope"` with that text in the detail (`DENIED_BY_SCOPE`, next to the grant refusal) |
| `event { id: "x" }` | as `call` | `E_PERMISSION "scope workspace:<id> needs workspaceId <id>, the event names none\|<x>"` |
| `event { id: "*" }` | an out-of-scope target is not visited (one extension cannot block the others) | listed in `skipped`, `skippedReasons[id] = "scope"`, stays active, not faulted |
| `status` | `extensions[].scope` = the scope as installed | — |

`event` reply: `{ delivered: [{ id, removed }], skipped: ["<id>"…], skippedReasons: { "<id>": "inactive" \| "not_visited" \| "scope" }, failed: [{ id, error }] }` — `skipped` unchanged (bare ids), `skippedReasons` new and always present (`{}` when nothing was skipped). Compatibility: additive except that a `workspace:<id>` extension — whose scope was never checked before — now needs its `workspaceId` on `install`, `call`, `event` and the `document` it reads; the refusal names the needed id and happens at install time. Not scoped by uri: events still carry `uri`/`text`/`language-id`/`revision` to an extension holding `editor.read` whatever its `roots:` (an event is not a document read; a redaction rule would be a new decision). |

---

## 7. Concrete End-to-End Flows

### 7.1 Flow A — Opening & Closing a 4K PNG, WebP, or SVG
1. **Closed:** 0 processes, 0 threads, 0 wakeups.
2. **Classify (`< 0.2 ms`):** `classify(path)` reads ≤ 64 KiB, checks magic bytes + `imagesize::blob_size`.
   - `.svg` → opens in ADR-0013 `Editor` with a **Preview** toggle (NSH `element::svg`).
   - `> 24 MP` or `> 64 MiB` on disk or exotic format (PSD/RAW/TIFF/HEIC) → info banner with dimensions → optional `scode-img` tiled sidecar over `<RasterView>`.
   - Standard raster (e.g., `3840×2160` PNG/WebP) → C2 Image Viewer tab (zero rope, zero sidecar).
3. **Fit-to-window & Zoom:** NSH `<Image src="file://..." />` decodes off-thread strictly at the visible viewport pixel bucket; zooms smoothly up to 100%, then scales the same texture with `imageRendering: "pixelated"` above 100% (zero oversized allocations).
4. **Close:** Unmount drops the lease immediately; `budget().clear()` on last image tab close evicts leftovers and runs `malloc_trim(0)` / `malloc_zone_pressure_relief`. Zero sidecars ever spawned.
   *(Accepted v1 note in PRD 110: Linux `<Image>` may invoke system GDK loaders at full size; an optional setting can route all untrusted images through `scode-img` on the exact same `<RasterView>`.)*

### 7.2 Flow B — Opening, Zooming, Searching, Selecting & Closing a 300-Page PDF
1. **Closed:** 0 processes, 0 threads, 0 wakeups.
2. **Classify & Spawn:** `classify()` detects `%PDF-`. Opens C2 PDF tab skeleton, opens the file `O_RDONLY | O_NOFOLLOW`, spawns `scode-pdf` with the read-only FD + socket. Child self-sandboxes before reading byte 0.
3. **Open:** `darkline/reader-core` parses only xref + page tree (`mmap` for files > 4 MiB, 0 background threads at open). Returns `{ pageCount, pages: [{w, h}…], exactSizes, outline, outlineTruncated, encrypted, wasEncrypted, passwordRejected?, info }` (§5.4): an encrypted document answers `encrypted: true` and waits for `open { password }`; page sizes are exact up to 20 000 pages. *(External file truncation triggers `SIGBUS` only inside `scode-pdf`, never `scode`.)*
4. **First Paint:** Virtualized `<List>` mounts `<RasterView>` strictly for visible pages. `scode-pdf` renders straight RGBA8 (no service tile cache), delivers raw pixels over the binary/shm plane → `ImageSrc::rgba` → rendered natively on GTK/AppKit/Win32/GPUI.
5. **Zoom:** Current GPU texture scales smoothly at 120 Hz while gesturing (never blank). After ~80–100 ms settle, `gen` bumps, stale renders cancel (`StopRender`), and pages > 2 Mpx switch to `512×512` visible-viewport tiles. Previous zoom leases drop immediately via `insert_transient`.
6. **Search (`Cmd/Ctrl+F`):** `find` runs lazily with 2 threads (`buildIndex: false`, capped matches), streaming paged matches `{ page, range, rects, preview, previewCut }` — `range` is a caret range, `rects` the highlight quads (§5.4); the quads draw natively on visible pages without re-rendering bitmaps. `cancel { gen }` stops an extraction in flight.
7. **Select, Copy & Export:** `<RasterView>` fetches per-page text geometry only for visible pages, runs selection hit-testing locally in Rust at 120 Hz, copies reading-order text on `Cmd/Ctrl+C`, and exposes `pdf.exportMarkdown` via `darkline/reader-export` (pure geometry, zero ML models).
8. **Hide / Close:** Hiding the tab drops all `<RasterView>` textures instantly and shuts down `scode-pdf` after 30 s. Closing the tab unmounts views, closes the socket, and reaps `scode-pdf`—returning 100% of service memory to the OS.

---

## 8. Structural Verification Protocol (Measuring Real Optimality)

Rather than targeting arbitrary synthetic MB ceilings, every wave is verified against **absolute structural invariants** plus **real combined-process profiling** (app PSS + service PSS + CPU + wakeups) to confirm minimal possible footprint:

| Verification Check | Structural Invariant | Measurement Method |
|---|---|---|
| **Idle (all viewers/services closed)** | **0** service processes, **0** reaper/worker threads, **0.0%** CPU, **0** wakeups/s | `pgrep -f scode-`, `/proc/<pid>/task`, 60 s voluntary context-switch delta |
| **Idle-open (viewer open, untouched 5 s)** | **0.0%** CPU, **0** wakeups/s across both app and service | `perf stat -e task-clock` + context-switch delta over 60 s |
| **Hidden viewer tab** | **0** retained bitmaps immediately; **0** processes after 30 s | Tab-switch PSS trace + `pgrep` |
| **Zero-copy & zero-JS check** | **0** pixel bytes allocated in QuickJS; minimal backing copy per visible pixel | Spike S10 trace comparing raw `w*h*4` vs measured combined app + service PSS (`smaps_rollup`) |
| **Teardown & leak freedom** | **0** upward PSS slope across **20 consecutive open → render → close cycles**; service reaped immediately on close | Automated 20-cycle open/close PSS trace |
| **Hostile file resilience** | **0** IDE crashes or hangs; child cleanly contained/terminated with inline reload card | Darkline 14 `fuzz/` regression seeds + 100 MP PNG bomb + runaway/malformed mock service |

---

## 9. Resolved Decisions Register (Closes Items 54–71)

Zero open blockers remain before W89.

| # | Decision | Final Resolution |
|---|---|---|
| **54** | App ID & trust roots | App ID: **`dev.nsh.scode`**. Defer `.nshpkg` `extensions.roots` until C2-OTA is actually needed. When created: offline Ed25519 root key held by owner, split first-party keys (`.app`, `.ext.*`, `.service.*`); **third parties never sign `.nshpkg`.** |
| **55** | OTA for scode's own TSX | **Off by default** (PRD 110 §7 zero startup network). Manual opt-in on direct installs later. |
| **56** | Document edit consent | First-party C1/C2 edits go through ADR-0013 `EditorDocument::edit` (atomic undoable `EditBatch`). C3/C4 have no document write in v1; future writes require declared capability + consent receipt. |
| **57** | ACP agents panel | **After viewers & core services.** Uses `lane` `acp_wire` + TLA+ specs, **0 warm agents**, user-started CLIs (`Claude Code`, `Codex`, `Gemini`, `opencode`), workspace trust + dedicated security review. |
| **58** | Vim mode | **Yes—opt-in, default off, C1 pure Rust crate (`scode-vim`)** adapted from `nsvim/editor-core` directly over `EditorDocument` (0 threads, 0 I/O, never TSX). |
| **59** | PDF v1 scope | **View (whole-page + 512 px tiled zoom), search, text select/copy, outline, PDF → Markdown export (`reader-export`).** Defer OCR (separate downloadable `scode-ocr` at 200 dpi / 2 threads later), signatures, forms, `reader-3d`. |
| **60** | DB client | **Not now** (`datum` is unlicensed; future standalone `scode-db`, SQLite first). |
| **61** | C4 third-party WASM timing | **M4 (post-viewers)** per ADR-0005 (`wasmtime`, `wasm32-wasip2`, lazy `scode-ext-host`). |
| **62** | Performance verification | **Locked to §8 structural invariants + real combined PSS/CPU profiling.** |
| **63** | Platform order | **Linux first** for C3 services; **run Pixel Spike S10 on Linux (GTK) and macOS (AppKit)**; Windows (Job Object + AppContainer) once protocol stabilizes. |
| **64** | Meaning of "on-demand" | **On-demand execution always** (0 idle); unified `ServiceLocator` resolves both bundled sibling binaries (`services/`, offline-first) and signed downloadable `.scsvc` bundles (`<data_dir>/services/`, for heavy optional packs). |
| **65** | PRD 010 scope | **Amended:** Image Viewer (F-34a) and PDF Viewer (F-34b) added as P1; F-34 routes through `classify()`. |
| **66** | `START-HERE.md` gate (item 52) | **Opened (`Approved: yes`)** for W89+ execution. |
| **67** | Untrusted workspaces (F-78) | **Amended:** First-party FD-only read-only sandboxed C3 viewers are permitted in untrusted folders. |
| **68** | In-app image decode note | **Accepted for v1** (NSH `<Image>` behind 64 KiB header & 24 MP/64 MiB guard, recorded in PRD 110); optional `scode-img` override available. |
| **69** | `nsh.json` `capabilities` | **Explicit minimal capabilities from commit 1** (never omit them; amends PRD 080 §9). |
| **70** | Sidecar packaging & ADR-0009 GPUI | Standalone packaged builds target **GTK 4 (Linux) / AppKit (macOS) / Win32 (Windows)** (`nsh package` refuses `--target gpui` per `docs/dev/gpui.md`). Sibling services are copied & signed/notarized in a post-`nsh package` step until upstream NSH adds native helper bundling. |
| **71** | License & code hygiene | **MIT / Apache-2.0 only.** Reject `datum` code (unlicensed), `giallo` (94 MiB, EUPL-1.2), unverified `unrar-rs`/Psychoscript, all upstream polling loops, and all caches that outlive their feature. |

---

## 10. Implementation Roadmap (Ready to Execute)

Build discipline on `usr1` (11 GB RAM, no swap): build **one Cargo workspace at a time** with `CARGO_PROFILE_DEV_DEBUG=0`.

| Wave | Scope | Concrete Deliverables | Verification Gate |
|---|---|---|---|
| **W89 — Pixel Spike S10** *(3–5 days)* | Prove the zero-copy pixel pipeline before writing host/PDF code. | Extend `research/probes/w29-bind/spike` on pinned NSH fork (`654a176`): dummy child streams synthetic `1224×1584` straight-RGBA8 frames over `scode-ipc/v1` (benchmark direct socket vs sealed `memfd`/shm) → Rust `<RasterView>` (`ImageSrc::rgba`). Prototype the GTK `glib::Bytes::from_owned` fork patch. | Measure exact frame handoff latency, combined app+child PSS vs raw `w*h*4`, 20-cycle open/close RSS stability, and lean image budget behavior with icons. |
| **W90 — Minimal Shell, Bridge & Router** *(1–2 weeks)* | Stand up the NSH app and fix binary file routing. | Create `nsh.json` (explicit minimal `capabilities`), `src/App.tsx`, `ext/scode-native` (`W42-bridge-plan.md` + ADR-0013 `EditorDocument` + `<RasterView>`), `ViewerRegistry`, hidden-tab unmount hook, and `scode-app::classify()` (≤ 64 KiB). Binary Info Card as first viewer. | Folder opens, Editor types/saves, 400 MB binary opens instant Info Card reading ≤ 64 KiB (`open_document` never called). |
| **W91 — Image Viewer** *(≤ 1 week)* | First user-visible on-demand feature, zero sidecar. | Wire C2 Image Viewer: 64 KiB `imagesize` guard, > 24 MP / > 64 MiB confirm card, NSH `<Image>` bucket decode + `imageRendering: pixelated` > 100%, `.svg` Editor + Preview toggle, `budget().clear()` on close. | 4K PNG, WebP, SVG, animated GIF, 100 MP bomb, truncated file; passes §8 invariants & 20-cycle teardown. |
| **W92 — `crates/scode-service`** *(1–2 weeks, parallel with W91)* | Reusable pure-Rust service host + TLA+ spec. | `scode-ipc/v1` control/binary/shm framer, `ProcessSupervisor` (self-exiting reaper, never-replay, sticky quarantine, generation cancel), `ServiceLocator`, `PlatformSandbox` trait + Linux FD-only self-sandbox (`Landlock` + `seccomp-bpf` + `cgroup v2`), `specs/tla/ServiceLifecycle.tla`. | Fault suite (hang, length lie, flood, crash, ignored EOF, orphan check) passes; TLC passes; 0 idle processes/threads/wakeups. |
| **W93 — PDF Viewer (`services/scode-pdf`)** *(2–3 weeks)* | End-to-end C3 visual service. | Separate Cargo workspace wrapping darkline `reader-core` + `hayro` patches + `reader-export` + `memtag` (no OCR/ops/gpu/mcp/js). Whole-page + 512 px tiled zoom, lazy 2-thread search, Rust 120 Hz text select/copy + a11y labels, outline, PDF→Markdown export. | Passes §8 invariants, darkline 14 `fuzz/` seeds, hidden-tab 30 s shutdown, and 20-cycle teardown. |
| **W94 — Packaging & Cross-Platform** *(1–2 weeks)* | Release packaging + macOS/Windows parity. | Post-`nsh package` sibling service bundling & signing (Linux archive, macOS notarized helpers, Windows Job Object + AppContainer); nightly §8 profiling suite. | Packaged builds install and run offline with 0 startup network calls (socket audit). |
| **W95+ — Modular Feature Waves** | Plug cleanly into `scode-service` / `ViewerRegistry` / `crates/`. | 1. `services/scode-archive` (ZIP) & `services/scode-img` (> 24 MP / PSD / RAW / TIFF / HEIC).<br>2. `services/scode-git` (`gitublo` + `notify`, 0 polling).<br>3. `crates/scode-vim` (C1 pure Rust `nsvim/editor-core`).<br>4. `services/scode-acp` (`lane` `acp_wire` + TLA+, 0 warm pool, security review).<br>5. **M4:** `crates/scode-ext` + `scode-ext-host` (C4 `wasmtime` `wasm32-wasip2`, darkline capability algebra + VeloFiles consent receipts).<br>6. Optional **C2-OTA `.nshpkg`** only if out-of-band first-party UI updates are ever needed. | Every wave passes §8 closed → open → closed profiling with 0 idle overhead. |
