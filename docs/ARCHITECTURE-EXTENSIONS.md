# scode — Extensions, On-Demand Features & Zero-Overhead Architecture

| | |
|---|---|
| Status | **Accepted — Canonical Single Source of Truth** (supersedes W88 `DECISIONS.md` & `nshpkg.md`; amends ADR-0005, ADR-0006, PRD 010/070/080/110) |
| Owner | owner (hmziq) |
| Last updated | 2026-12-22 |
| Depends on | [ADR-0003](adr/0003-rust-tsx-split.md), [ADR-0012](adr/0012-ecosystem-dependencies.md), [ADR-0013](adr/0013-shared-editor-document.md) |
| Evidence base | Verified against `scode` (`crates/`), `references/nsh` (`d972f1e`), pinned NSH v0.10.0 fork (`654a176`), and W88 per-repo surveys (`research/notes/ext-survey/*.md`) |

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
| **C3 — Disposable Out-of-Process Services** | Heavy parsers, hostile formats, multi-repo I/O, external CLIs | **`scode-pdf`** (`darkline/reader-core`), **`scode-img`** (> 24 MP tiling & PSD/RAW/TIFF/HEIC), **`scode-archive`** (ZIP), **`scode-git`** (`gitublo` + `notify`), **`scode-acp`** (`lane` wire, 0 warm pool), future `scode-ocr`, `scode-db` | **Separate Cargo workspace per service** (`services/<name>/`), resolved by one `ServiceLocator` (`services/` bundled or `<data_dir>/services/` signed download) | **0 B RAM, 0 processes, 0 threads, 0 FDs, 0 wakeups** | **1 process per open document** (viewers) or **1 per open panel** (Git/Archive); exits on close → **100% OS memory reclaim** | Inherited read-only FD + child self-sandbox (Linux `Landlock` + `seccomp-bpf` + `NO_NEW_PRIVS` + `cgroup v2`; Win Job Object + AppContainer; macOS Seatbelt) |
| **C4 — Third-Party Sandboxed Extensions** *(M4)* | Untrusted community plugins | Linters, diagnostics, decorations, custom data previewers, document transforms | Signed `.scx` (`wasm32-wasip2` components) in lazy **`scode-ext-host`** (`wasmtime`) | **0 B RAM, 0 processes** when none enabled | Fuel + epoch wall clock + bounded linear memory; host exits when 0 active | Empty WASI ctx (zero ambient fs/net/env) + `darkline` exact-match capability algebra & inbound redaction + `VeloFiles` consent receipts |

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
| u32 LE header_len     | u32 LE payload_len     | UTF-8 JSON header       | Optional raw binary       |
| (protocol cap 64 KiB) | (validated == w*h*4)   | {id, gen, op, ...}      | (straight RGBA8 / mesh)   |
+-----------------------+------------------------+-------------------------+---------------------------+
```

- **Text/structured services** (`scode-git`, `scode-archive`, `scode-acp`) send `payload_len = 0`.
- **Visual services** (`scode-pdf`, `scode-img`) support two interchangeable zero-JS pixel modes under the same header contract:
  1. **Direct socket binary payload (baseline):** Reader thread reads straight RGBA8 directly into a single `Vec<u8>` → `ImageSrc::rgba` (zero base64, zero QuickJS, zero unsafe).
  2. **Sealed shared-memory viewport ring (zero-copy peak optimization):** Because `ImageSrc::rgba` accepts any `AsRef<[u8]> + Send + Sync`, the header may reference an immutable read-only sealed `memfd` / `shm` / `CreateFileMapping` slot (`"shm": { "slot", "len" }`) written once by the service and handed directly to `ImageSrc::rgba` with **zero user-space byte copies**.
- **Eliminating backend copies (GTK fork patch):** On macOS, opaque `ImageSrc::rgba` is already zero-copy via `CGDataProvider` (`nsh-platform-apple/src/rgba.rs:34-59`). On Linux GTK, `nsh-platform-linux/src/image.rs` (`from_rgba`) currently calls `rgba.to_vec()` before constructing `gdk::MemoryTexture`—carry a small NSH fork patch wrapping the shared `ImageData` directly with `glib::Bytes::from_owned`, eliminating that full-frame copy (and matching macOS's single backing store + GPU texture).
- **Mandatory safety & cancellation invariants:**
  1. Validate `w > 0 && h > 0 && (w as u64) * (h as u64) * 4 == payload_len as u64` *before* calling `ImageSrc::rgba` (which panics on mismatch).
  2. **Alpha contract:** `ImageSrc::rgba` expects **straight** RGBA8. `darkline`'s `Document::render` returns straight RGBA8 whereas `render_into` returns premultiplied (`darkline.md` §3.1). Always render onto an opaque page background and assert straight alpha.
  3. **Monotonic `gen` cancellation:** Every zoom, resize, or document change bumps `gen`. Stale replies (`reply.gen < current_gen`) drop immediately on the reader thread before touching the UI; active renders receive `cancel(gen)` to unwind `StopRender`.
  4. **Panic containment:** Services wrap command dispatch in `catch_unwind` (OwlCommander `Bridge` pattern) to return a structured error with the same request `id`.

### 5.3 Host-Owned Rust Component (`<RasterView />` in `ext/scode-native`)

- Exposes a thin `#[component] RasterView` via `#[native_module]`, owning a Rust `Signal<Option<ImageSrc>>` per visible page or tile slot.
- **Viewport-only tiling (minimizes both peak RAM and render CPU):**
  - Pages `≤ 2 Mpx` (e.g., Letter @ 100%–200%): single whole-page bitmap (darkline renders directly without recording a display list).
  - Pages `> 2 Mpx` (deep zoom): `512×512` device-pixel-snapped tiles covering **strictly the visible viewport** (small tiles keep scratch buffers tiny and cancel cleanly on fast pan/zoom).
  - **0% overscan at 4K / high-DPI** and **0 bitmap/tile cache in `scode-pdf`** (only bounded display lists + glyph cache live in the service while a page is visible).
- **120 Hz Rust-side text selection, search highlights & accessibility:**
  - `<RasterView>` fetches lightweight per-page text geometry only for visible pages, runs drag hit-testing and paints translucent highlight/selection quads natively in Rust (**0 JS, 0 IPC per mousemove, 0 bitmap re-renders**), and exposes visible page text as its accessible label.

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
| **Tab closed** | Unmount view → close socket → child exits on EOF → `killpg` + reap if still alive after 250 ms. On last C2 image tab close, call `nsh_core::image::budget().clear()` (triggers `malloc_trim(0)` / `malloc_zone_pressure_relief`). Reaper exits when active service count reaches 0. | **0 processes; 100% OS reclaim** |
| **Crash / OOM / timeout** | Never silently replay (VeloFiles rule); quarantine invocation (darkline sticky-fault rule); render inline *"Viewer stopped — [Reload]"* banner. | Core IDE unaffected |

### 6.2 Process Cardinality
- **Pure viewers (`scode-pdf`, `scode-img`):** **1 process per open visible document** — guarantees complete kernel memory reclamation per tab close, strict single-FD isolation, and single-tab crash containment.
- **Panel services (`scode-git`, `scode-archive`, `scode-acp`):** **1 process per open panel**, torn down on panel close (`scode-git` uses `notify` with 300 ms debounce; `scode-acp` keeps **0 warm agents**).

### 6.3 OS Sandboxing (FD-Only + Self-Restriction)

Pure viewers execute **no workspace code** and receive **only one read-only file descriptor**, making them safe even inside untrusted folders (amending F-78).

| Layer | Linux (Batch 1) | macOS (Batch 1b) | Windows (Batch 2) |
|---|---|---|---|
| **File authority** | Parent opens `O_RDONLY \| O_NOFOLLOW`, passes FD as child `stdin` + local socket as `stdout` (child gets **no filesystem path**). | Same | Inherited read-only handle + named pipe |
| **Self-sandbox (before parsing byte 0)** | `PR_SET_NO_NEW_PRIVS`, empty **Landlock** ruleset (or read-only system font dirs for PDF fallback), **seccomp-bpf** denying `socket`/`connect`/`execve`/`fork` | Seatbelt profile | AppContainer / restricted token |
| **Memory-bomb protection** | **Never use `RLIMIT_AS`** (breaks `mmap`, which darkline uses for PDFs > 4 MiB). Use **cgroup v2 `memory.max`** when available + darkline's **`memtag` counting allocator** inside the child. | `memtag` allocator + Mach footprint watchdog | Job Object memory limit + `memtag` |
| **Orphan prevention** | Socket EOF exit + own process group (`setpgid`/`killpg`) + `pidfd`. *(Never set `PR_SET_PDEATHSIG` from a transient/tokio blocking thread—it fires on calling-thread exit.)* | Socket EOF + `kqueue` parent-death watcher + `killpg` | Job Object `KILL_ON_JOB_CLOSE` |
| **Runaway protection** | Per-request wall deadline in `scode-service` → kill process group | Same | Same |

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
3. **Open:** `darkline/reader-core` parses only xref + page tree (`mmap` for files > 4 MiB, 0 background threads at open). Returns `{ pageCount, pages: [{w, h}...], outline, encrypted }`. *(External file truncation triggers `SIGBUS` only inside `scode-pdf`, never `scode`.)*
4. **First Paint:** Virtualized `<List>` mounts `<RasterView>` strictly for visible pages. `scode-pdf` renders straight RGBA8 (no service tile cache), delivers raw pixels over the binary/shm plane → `ImageSrc::rgba` → rendered natively on GTK/AppKit/Win32/GPUI.
5. **Zoom:** Current GPU texture scales smoothly at 120 Hz while gesturing (never blank). After ~80–100 ms settle, `gen` bumps, stale renders cancel (`StopRender`), and pages > 2 Mpx switch to `512×512` visible-viewport tiles. Previous zoom leases drop immediately via `insert_transient`.
6. **Search (`Cmd/Ctrl+F`):** `find` runs lazily with 2 threads (`buildIndex: false`, capped matches), streaming compact `{ page, range, preview }` JSON hits; highlight quads draw natively on visible pages without re-rendering bitmaps.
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
