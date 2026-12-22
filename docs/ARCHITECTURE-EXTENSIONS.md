# scode — Extensions, On-Demand Features & Performance Architecture

| | |
|---|---|
| Status | **Accepted — Canonical Single Source of Truth** (supersedes `research/notes/ext-survey/DECISIONS.md`; amends ADR-0005, ADR-0006, PRD 010/070/080/110) |
| Owner | owner (hmziq) |
| Last updated | 2026-12-22 |
| Depends on | [ADR-0003](adr/0003-rust-tsx-split.md), [ADR-0012](adr/0012-ecosystem-dependencies.md), [ADR-0013](adr/0013-shared-editor-document.md), [100-performance.md](prd/100-performance.md) |
| Evidence base | Verified against `scode` HEAD `9bb0883`, `references/nsh` (`d972f1e`), pinned NSH v0.10.0 fork (`654a176`), and W88 repo surveys (`research/notes/ext-survey/*.md`) |

---

## 1. North Star & Design Principles

Modern editors fail on efficiency for structural reasons: VS Code carries Chromium + an always-on Node extension host; Zed compiles heavy subsystems into one process with resident GPU/allocator caches. **scode wins on both peak and idle CPU and RAM by enforcing five non-negotiable architectural laws:**

1. **Zero cost when unused.** An installed feature that is not currently open must cost **0 processes, 0 threads, 0 timers, 0 watches, 0 wakeups/s, and ~0 B active RAM**.
2. **Pay for the viewport, never the file or the zoom.** Memory scales with visible pixels and active tabs—never with document page count, repository size, or hidden tabs.
3. **Right mechanism for each workload.** Do not force themes, Vim keymaps, image viewers, PDF parsers, Git dashboards, and untrusted third-party plugins through one leaky abstraction. Use five crisp, composable classes behind one clean registry and one binary IPC protocol.
4. **Zero pixels and zero document text through QuickJS.** Document edits stay in Rust via ADR-0013 `EditorDocument`; decoded bitmaps and PDF tiles travel over a binary socket directly into a Rust NSH component (`ImageSrc::rgba`), never base64/JSON/JS.
5. **Deterministic OS-level teardown.** Heavy and untrusted parsers live in disposable OS processes whose exit guarantees 100% kernel memory reclamation—immune to allocator fragmentation, crashes, and memory bombs.

> **Standing trade-off (ADR-0013):** When CPU and RAM trade off, **CPU wins** (zero background wakeups, zero polling, zero redundant copies/encodes), while peak RAM is hard-capped per class. Bundle size is secondary to idle and peak runtime footprint.

---

## 2. The Five-Class Modular Architecture

Every optional capability in `scode` belongs to exactly one class based on its **runtime weight**, **latency requirements**, and **trust boundary**.

| Class | Workload Profile | Examples | Where Code Lives | Idle Cost (Unused) | Peak Cost & Teardown | Trust & Isolation |
|---|---|---|---|---|---|---|
| **C0 — Declarative Data** | Zero-code configuration | Themes, keybindings, snippets, tree-sitter `.scm` queries, viewer routing metadata | JSON / `.scm` packs | **0 B active, 0 threads, 0 wakeups** | KiB | Data only; zero code execution |
| **C1 — Pure In-Process Micro-Core** | Sub-ms key-path logic; **strict gate: ≤ 512 KiB, 0 threads, 0 I/O, 0 timers** | **Vim mode** (`scode-vim`, adapted from `nsvim/editor-core`), **Smart Rules** (`VeloFiles/smart-rules-core`) | Pure Rust crate in `crates/`, opt-in feature flag, wired directly to ADR-0013 `EditorDocument` | **0 B when off**; KiB when on, **0 wakeups** | KiB; zero IPC on keystroke | First-party audited Rust only |
| **C2 — Built-In Host Viewers & Thin UI** | Thin TSX chrome + reusable Rust rendering surfaces | **Standard Image Viewer** (NSH `<Image>`), **Binary Info Card**, **PDF/Archive/Git tab chrome**, **`<RasterView>`** (`ImageSrc::rgba`) | App TSX behind `ViewerRegistry` + thin Rust components in `ext/scode-native` | **Registry metadata only (≤ 1 MiB total for all viewers); 0 threads, 0 wakeups** | Viewport textures only; hidden tabs unmount bitmaps immediately; explicit cache release on close | First-party app code |
| **C3 — Disposable Out-of-Process Services** | Heavy parsers, hostile file formats, multi-repo I/O, external CLIs | **`scode-pdf`** (`darkline/reader-core`), **`scode-img`** (> 24 MP tiling & PSD/RAW/TIFF/HEIC), **`scode-archive`** (ZIP), **`scode-git`** (`gitublo` + `notify`), **`scode-acp`** (`lane` wire, 0 warm pool), future `scode-ocr`, `scode-db` | **Separate Cargo workspace per service** (`services/<name>/`), resolved by one `ServiceLocator` (`services/` bundled or `<data_dir>/services/` signed download) | **0 B RAM, 0 processes, 0 threads, 0 FDs, 0 wakeups** | **1 process per open document** (pure viewers) or **1 per open panel** (Git/Archive); killed on close → **100% OS reclaim in ≤ 250 ms** | FD-only file handle + child self-sandbox (Linux `Landlock` + `seccomp-bpf` + `NO_NEW_PRIVS` + `cgroup v2`; Win Job Object + AppContainer; macOS Seatbelt) |
| **C4 — Third-Party Sandboxed Extensions** *(M4)* | Untrusted community plugins | Linters, diagnostics, decorations, custom data previewers, document transforms | Signed `.scx` (`wasm32-wasip2` components) run in lazy **`scode-ext-host`** (`wasmtime`) | **0 B RAM, 0 processes** when none enabled | Fuel + epoch wall clock + 64 MiB linear memory cap; host exits when 0 active | Empty WASI ctx (zero ambient fs/net/env) + `darkline` exact-match capability algebra & inbound redaction + `VeloFiles` consent receipts |

### Explicit Rules on `.nshpkg` and NSH MiniApps (Verified Against NSH Source)

Direct inspection of `references/nsh/docs/dev/extensions.md`, `sandbox.md`, and `embedding.md` establishes three hard platform facts that permanently replace earlier draft assumptions:

1. **`.nshpkg` is NOT a security boundary.** An `.nshpkg` extension runs inside the host app's own QuickJS VM with the host's single `Access` grant and may statically import host Rust modules (`ext/scode-native`). **Third-party code MUST NEVER be signed or loaded as `.nshpkg`.**
2. **`.nshpkg` is NOT lazy and CANNOT unload.** `Extensions.activate(api)` activates all installed packages at startup, and QuickJS cannot unload modules until restart. Using `.nshpkg` for built-in viewers saves zero RAM over built-in TSX behind `ViewerRegistry` while adding signing/version-skew complexity.
   - **Rule:** Viewers ship as **C2 built-in TSX behind `ViewerRegistry`**. `.nshpkg` is reserved solely as an optional future first-party delivery channel (**C2-OTA**) if an official UI add-on must ship between app releases—reusing the exact same `ViewerRegistry` / `HostApi` contract and strictly signed by an offline first-party root key.
3. **NSH MiniApps are dropped.** MiniApps (`AppView`) are an embedder API for native Swift/Kotlin/Rust host apps; standalone NSH TSX apps have no host element to dock a second engine into IDE tabs. Third-party isolation is **C4 WASM (`wasmtime`)** only.

---

## 3. Clean Module Boundaries & Dependency DAG

Zero circular dependencies, zero `nsh-*` types in core crates (ADR-0003), and zero heavy third-party parsers polluting the root workspace or OOMing constrained dev boxes (such as `usr1` with 11 GB RAM and no swap).

```text
                       ┌──────────────────────────────────────┐
                       │  src/ (Minimal TSX Workbench Chrome) │
                       │  Dock, ViewerRegistry, Toolbars,     │
                       │  Find Bar, Skeletons (metadata only) │
                       └──────────────────┬───────────────────┘
                                          │ typed NSH bindings (no pixels, no full text)
                       ┌──────────────────▼───────────────────┐
                       │  ext/scode-native (Thin NSH Bridge)  │  ← ONLY crate touching nsh-core/nsh-base
                       │  • EditorDocument adapter (ADR-0013) │
                       │  • <RasterView /> (ImageSrc::rgba)   │
                       │  • ServiceBridge & image budget ctrl │
                       └───────┬──────────────────────┬───────┘
                               │                      │
         ┌─────────────────────▼──────┐    ┌──────────▼──────────────────┐
         │  crates/ (Root Workspace)  │    │  crates/scode-service       │
         │  scode-proto (leaf)        │    │  (pure Rust, 0 nsh-* deps,  │
         │  scode-doc, scode-syntax,  │    │   #![forbid(unsafe_code)])  │
         │  scode-languages, scode-   │    │  • scode-ipc/v1 binary pipe │
         │  workspace, scode-index,   │    │  • ProcessSupervisor + reap │
         │  scode-lsp, scode-search,  │    │  • Generation & cancel      │
         │  scode-app (+ classify()), │    │  • ServiceLocator (bundled  │
         │  scode-vim (C1, optional), │    │    + signed .scsvc ready)   │
         │  scode-ext (M4: capability │    │  • PlatformSandbox trait    │
         │   algebra, receipts, WASM) │    └──────────────┬──────────────┘
         └────────────────────────────┘                   │ Local Socket + Inherited RO FD
                                                          │ (JSON header + raw binary payload)
                                           ┌──────────────▼─────────────────────────┐
                                           │  services/ (Separate Cargo Workspaces) │
                                           │  • services/scode-pdf/   (reader-core) │
                                           │  • services/scode-img/   (>24MP/exotic)│
                                           │  • services/scode-archive/ (ZIP)       │
                                           │  • services/scode-git/   (gitublo)     │
                                           │  • services/scode-acp/   (lane wire)   │
                                           └────────────────────────────────────────┘
```

### Why Every C3 Service Gets Its Own Cargo Workspace
- `darkline/reader-core` relies on `[patch.crates-io]` security hardening (`references/darkline/Cargo.toml:72-163`), which Cargo only honors at a workspace root. Keeping `services/scode-pdf/` separate prevents it from mutating `scode`'s core dependency graph or `Cargo.lock`.
- Each service builds independently (`CARGO_PROFILE_DEV_DEBUG=0` on low-RAM machines) without compiling `hayro` + `vello_cpu` + `gix` + `nsh-base` simultaneously.
- The **exact same** `ServiceLocator` resolves binaries from either:
  1. **Bundled sibling directory** (`services/<id>` shipped beside the app binary—zero setup, 100% offline-first for core services like `scode-pdf`, `scode-archive`, `scode-git`), or
  2. **On-demand signed download directory** (`<data_dir>/services/<id>/<ver>/`, verified by Ed25519 signature + SHA-256 + revocation list—used for heavy/optional services like `scode-ocr`, `scode-img`, `scode-db`).

---

## 4. Universal Resource Router (`scode-app::classify`)

Currently, `crates/scode-app/src/project.rs:28,128-138` reads up to **512 MiB** of a file *before* checking for NUL bytes and rejecting binaries. Opening a 400 MB PDF would burn 400 MB of RAM just to return `E_UNSUPPORTED`.

**Fix:** Every file open (Explorer click, Quick Open, CLI argument, OS "Open with scode") routes through `scode-app::classify(path)` **before** calling `open_document`:

1. Open with `O_RDONLY | O_NOFOLLOW`, `fstat` regular file size, read **at most 64 KiB**.
2. Sniff magic bytes + dimensions (`imagesize::blob_size` for raster; `%PDF-` in first 1 KiB for PDF; `PK\x03\x04` for ZIP; NUL-byte / UTF-8 scan for text). Never trust file extensions alone.
3. Dispatch cleanly:

| Classified Kind | Target | Rope Allocated? | Service Spawned? |
|---|---|---|---|
| **Text / Source** (including `.svg`) | ADR-0013 `EditorDocument` (`.svg` offers a **Preview** toggle via NSH `element::svg`) | Yes (shared) | No |
| **Standard Raster Image** (PNG, JPEG, WebP, GIF, ICO, BMP; `≤ 24 MP` & `≤ 64 MiB` on disk) | C2 Built-in Image Viewer (NSH `<Image>`) | **No** | **No** |
| **Oversized (`> 24 MP`) or Exotic Image** (PSD, RAW, TIFF, HEIC, AVIF, EXR) | Info banner (exact dimensions & RAM) → optional C3 `scode-img` tiled viewer | **No** | Only on confirm |
| **PDF** (`%PDF-`) | C2 PDF Chrome + `<RasterView>` + C3 `scode-pdf` | **No** | Yes (lazy, 1 per doc) |
| **Archive** (`.zip`) | C2 Archive Tree + C3 `scode-archive` | **No** | Yes (lazy, 1 per panel) |
| **Unknown Binary** | C2 Binary Info Card (size, magic, *"Open as Text"*, *"Reveal"*) | **No** | **No** |

---

## 5. Pixel Surface & Binary IPC Contract

### 5.1 Verified NSH Rendering Primitives

| NSH Surface | Verdict | Verified Reason (`references/nsh` + v0.10.0 fork) |
|---|---|---|
| **`image(ImageSrc::rgba(w, h, px))`** | **ADOPT** (for C3 visual services) | Straight (non-premultiplied) RGBA8, zero-copy in `nsh-core`, `.size(Size<Points>)` for HiDPI, works on **GTK 4, AppKit, Win32, GPUI, iOS, Android, Web, TUI** (`element/asset.rs:211`). Marked **transient** (`decoded.rs:365`, `memory.rs:341`): drops immediately when its last view lease ends. **Rust-only** (`element/value.rs:544`). |
| **`<Image src="file://...">` + `element::svg`** | **ADOPT** (for C2 standard images) | Off-thread decoding at viewport size buckets (`1024`/`2048`/`4096`), EXIF orientation, animated GIF/WebP streaming, built-in SVG bomb guards (`MAX_BYTES = 16 MiB`, `MAX_LAYER_PIXELS = 64M`, `catch_unwind`). |
| NDJSON / base64 / `data:` / `blob:` PNG | **REJECT** | 33% base64 inflation, PNG encode+decode CPU waste, QuickJS heap churn and GC stalls. |
| `Canvas` (`putImageData`) | **REJECT** | Explicitly unsupported (`docs/dev/canvas.md:45`). Used only for lightweight vector overlays if needed. |
| `GpuView` (`wgpu`) | **REJECT** | Draws **nothing on GPUI** (`docs/dev/gpu-views.md:113`; empty arm on fork `mount.rs:394`), reads back to CPU on GTK, adds 20–60 MiB GPU driver state + render thread. |
| `WebView` | **REJECT** | WebKitGTK is linked eagerly on Linux (`docs/dev/linux.md`); no uniform text-selection/search API. |

### 5.2 Unified Framed Binary Protocol (`scode-ipc/v1`)

All C3 services speak **one protocol** over a single local socket (`UnixStream` on Unix, named pipe on Windows):

```text
+-----------------------+------------------------+-------------------------+---------------------------+
| u32 LE header_len     | u32 LE payload_len     | UTF-8 JSON header       | Optional raw binary       |
| (hard cap: 64 KiB)    | (hard cap: 64 MiB)     | {id, gen, op, ...}      | (straight RGBA8 / mesh)   |
+-----------------------+------------------------+-------------------------+---------------------------+
```

- **Text-only services** (`scode-git`, `scode-archive`, `scode-acp`) send `payload_len = 0`.
- **Visual services** (`scode-pdf`, `scode-img`) stream raw straight RGBA8 bytes in `payload`.
- **Safety invariants (enforced before allocation):**
  1. Reject any frame where `header_len > 64 KiB` or `payload_len > 64 MiB`.
  2. For `fmt == "rgba8"`, assert `w > 0 && h > 0 && (w as u64) * (h as u64) * 4 == payload_len as u64` *before* calling `ImageSrc::rgba` (which panics on mismatch—`element/asset.rs`).
  3. **Alpha contract:** `ImageSrc::rgba` requires **straight** RGBA8. In `darkline`, `Document::render` outputs straight RGBA8 whereas `render_into` outputs premultiplied (`darkline.md` §3.1). Always render onto an opaque page background (white default) and assert straight alpha.
  4. **Monotonic `gen` cancellation:** Every zoom, viewport resize, or document change increments `gen`. Replies with `reply.gen < current_gen` are dropped immediately on the reader thread before touching the UI thread; in-flight work receives `{"op":"cancel","gen":old_gen}` to unwind `StopRender`.
  5. **Panic containment:** Services wrap dispatch in `catch_unwind` (OwlCommander `Bridge` pattern) so unexpected panics return a structured same-`id` error response before exit.
  6. **Future zero-copy upgrade:** Do **not** start with shared memory (`unsafe`, cross-platform sealing complexity; local socket transfer of a 7.4 MiB page is ~2 ms vs 20–300 ms rasterization). Because `ImageSrc::rgba` accepts any `AsRef<[u8]> + Send + Sync`, a sealed `memfd`/shm buffer can replace `Vec<u8>` later with zero API changes if profiling ever demands it.

### 5.3 Host-Owned Rust Component (`<RasterView />` in `ext/scode-native`)

TSX never handles pixel buffers or per-mousemove hit testing. `ext/scode-native` exports `<RasterView>` via `#[native_module]`:

- Holds a Rust `Signal<Option<ImageSrc>>` per visible page/tile slot.
- The `scode-service` reader thread reads raw RGBA8 directly into `Vec<u8>`, validates dimensions + `gen`, wraps it in `ImageSrc::rgba(w, h, vec).size(logical_pt)`, and posts to the engine thread.
- **Viewport memory discipline:**
  - Pages `≤ 4 Mpx` (e.g., Letter @ 200% = `1.94 Mpx` = `7.39 MiB`): render as one whole-page bitmap (darkline renders whole pages directly without recording a display list).
  - Pages `> 4 Mpx` (deep zoom): render `1024×1024` device-pixel-snapped regions covering **only the visible viewport**.
  - **No duplicate bitmap cache in the service.** The app owns visible tiles; the service caches only display lists (capped at 48–64 MiB) and glyph cache (8 MiB).
  - **Adaptive overscan:** On GTK, `from_rgba` currently calls `rgba.to_vec()` and charges 2× for texture + GPU upload (up to 3 copies total while visible). Scale overscan down to **0% at 4K viewports** so visible app textures stay bounded. Carry a small optional NSH fork patch (`glib::Bytes::from_owned` over shared `ImageData` in `nsh-platform-linux/src/image.rs`) if Spike S10 confirms GTK exceeds budget.
- **120 Hz Local Text Selection & Search Overlays:**
  - `<RasterView>` fetches the lightweight per-page text layout (`~150 KiB` for a dense page) **only for visible pages**.
  - Pointer drag hit-testing and selection/search highlight rectangles run in Rust inside `<RasterView>`—**0 IPC and 0 JS per mousemove**, and **0 bitmap re-renders**.
  - **Accessibility:** Expose each visible page's extracted text as `<RasterView>`'s accessible label from v1.

---

## 6. Lifecycle, Tab Visibility & OS Sandboxing

### 6.1 Zero-Idle Lifecycle & Hidden-Tab Teardown

PRD 080 §2 keeps every `DockArea` editor tab mounted so undo history stays instant. **Viewer tabs MUST NOT follow that rule**—five hidden PDF tabs would pin five processes and hundreds of megabytes of bitmaps.

| State | Action | Cost |
|---|---|---|
| **App start** | Register C2 viewers in `ViewerRegistry`. Set NSH image budget to **32 MiB** and encoded cache to **4 MiB** (`nsh_core::image::budget().set_limit(...)`). | 0 services, 0 reaper threads, 0 timers, 0 wakeups |
| **First open** | `classify(path)` → spawn service only if C3 needed. | 1 child + 1 blocked reader thread |
| **Visible, idle ≥ 5 s** | Nothing scheduled; zero polling loops. | **0.0% CPU, 0 wakeups/s** |
| **Tab hidden** | Unmount `<RasterView>` immediately (NSH `insert_transient` drops textures instantly). Start a single one-shot **30 s** idle timer; if still hidden, stop service while TSX retains `{path, page, scrollOffset, zoom, query}` (~200 B). | **~0 B RAM, 0% CPU** |
| **Tab shown again** | Respawn service, reopen doc (darkline xref parse: ~1–40 ms), restore viewport. | Instant resume |
| **Tab closed** | Unmount view → close socket → child exits on EOF → `killpg` + reap after **250 ms**. On last C2 image tab close, call `nsh_core::image::budget().clear()` (triggers `malloc_trim(0)` / `malloc_zone_pressure_relief`). Reaper exits when active service count hits 0. | **0 processes within 250 ms; app RSS within 5 MiB of baseline within 1 s** |
| **Crash / OOM / timeout** | Never replay silently (VeloFiles rule); quarantine invocation (darkline sticky-fault rule); render inline *"Viewer stopped — [Reload]"* banner. | Core IDE unaffected |

### 6.2 Process Cardinality (Matched to Workload)
- **Pure document viewers (`scode-pdf`, `scode-img`):** **1 process per open visible document** (no shared pool). Why: instant 100% OS kernel reclaim on tab close without allocator trimming, strict single-file FD sandbox isolation, and crash isolation to one tab.
- **Workspace/panel services (`scode-git`, `scode-archive`, `scode-acp`):** **1 process per open panel**, killed when the panel closes. (`scode-git` uses `notify` with 300 ms debounce—zero polling; `scode-acp` has **zero warm pool**.)

### 6.3 OS Sandboxing (FD-Only + Self-Restriction)

Workspace files (PDFs, images, archives) are **untrusted data** (PRD 110 §2). Because pure viewers execute **no workspace code** and receive **only one read-only file descriptor**, they are safe to run even in untrusted workspaces (amending F-78).

| Layer | Linux (Batch 1) | macOS (Batch 1b) | Windows (Batch 2) |
|---|---|---|---|
| **File authority** | Parent opens file `O_RDONLY \| O_NOFOLLOW`, passes handle as child `stdin` + `UnixStream` as `stdout` (keeps `scode-service` `#![forbid(unsafe_code)]`). Child receives **no filesystem path**. | Same | Inherited read-only handle + named pipe |
| **Self-sandbox (before parsing 1 byte)** | `PR_SET_NO_NEW_PRIVS`, empty **Landlock** ruleset (or read-only system font dirs for PDF fallback), **seccomp-bpf** blocking `socket`/`connect`/`execve`/`fork` | Seatbelt sandbox profile (spiked in W94) | AppContainer / restricted token |
| **Memory cap** | **Never use `RLIMIT_AS`** (breaks `mmap`, which darkline uses for PDFs > 4 MiB!). Use **cgroup v2 `memory.max`** when available + darkline's **`memtag` counting allocator** (hard 256 MiB ceiling inside child). | `memtag` hard ceiling + Mach footprint watchdog | Job Object (`JOB_OBJECT_LIMIT_PROCESS_MEMORY`) + `memtag` |
| **Orphan prevention** | Socket EOF exit + own process group (`setpgid`/`killpg`) + `pidfd`. *(Do **not** set `PR_SET_PDEATHSIG` from a transient/tokio blocking thread—it fires on calling-thread exit!)* | Socket EOF + `kqueue` parent-death watcher + `killpg` | Job Object `KILL_ON_JOB_CLOSE` |
| **Runaway work** | Per-request wall deadline in `scode-service` → kill process group | Same | Same |

---

## 7. Concrete End-to-End Flows

### 7.1 Flow A — Opening & Closing a 4K PNG, WebP, or SVG

1. **Closed:** 0 processes, 0 threads, 0 wakeups.
2. **Classify (`< 0.2 ms`):** `classify(path)` reads ≤ 64 KiB, sniffs magic bytes + `imagesize::blob_size`.
   - `.svg` → opens in ADR-0013 `Editor` with a **Preview** toggle (NSH `element::svg`, capped at 16 MiB / 64M layer pixels).
   - `> 24 MP` or `> 64 MiB` on disk or exotic format (PSD/RAW/TIFF/HEIC) → shows lightweight info card (dimensions, estimated RAM, *"Open Tiled"* via `scode-img`).
   - `3840×2160` (8.3 MP) PNG/WebP → opens C2 Image Viewer tab (zero rope, zero sidecar).
3. **Fit-to-window render:** NSH `<Image src="file://..." />` decodes off-thread into the viewport bucket (e.g., `1200×675` ≈ **~6.2 MiB** counted on GTK; transient full decode brief).
4. **Zoom to 100%+:** View grows; NSH seamlessly upgrades to the 4096 px bucket (`31.6 MiB`, counted as `63.3 MiB` on GTK). Above 100%, NSH scales the same texture with `imageRendering: "pixelated"` for crisp pixels—no larger allocation.
5. **Close tab:** View unmounts → lease ends. Because `63.3 MiB > 32 MiB` budget limit, NSH drops the entry immediately (`memory.rs`). Calling `budget().clear()` on last image tab close clears any smaller cached image and triggers `malloc_trim(0)` / `malloc_zone_pressure_relief`. **Back to baseline within < 200 ms; zero sidecars spawned.**
   *(Accepted v1 risk recorded in PRD 110: Linux NSH `<Image>` invokes system GDK loaders at full size; if strict crash isolation for untrusted images is ever required, set a config flag to route all images through `scode-img` using the same `<RasterView>`.)*

### 7.2 Flow B — Opening, Zooming, Searching, Selecting & Closing a 300-Page PDF

1. **Closed:** 0 processes, 0 threads, 0 wakeups.
2. **Classify & Spawn:** `classify()` sees `%PDF-`. Opens C2 PDF tab skeleton; parent opens file `O_RDONLY | O_NOFOLLOW` and spawns `scode-pdf` with the read-only FD + local socket. Child self-sandboxes before reading byte 0.
3. **Open (`~1–40 ms`):** `darkline/reader-core` reads xref + page tree lazily (`≤ 4 MiB` read, `> 4 MiB` `mmap`; 0 background threads). Returns `{ pageCount: 300, pages: [{w, h}...], outline, encrypted }`. *(If another process truncates the mapped file, `SIGBUS` kills only `scode-pdf`, never `scode`.)*
4. **First paint:** Virtualized `<List>` mounts `<RasterView>` only for visible pages (1–2 pages). Requests `render { page, scale, gen: 1 }`. `scode-pdf` renders straight RGBA8 (`1.85 MiB` @ 100% / `7.39 MiB` @ 200% for Letter) under hard caps (display lists ≤ 64 MiB, glyph cache ≤ 8 MiB, text index ≤ 32 MiB, **0 tile cache in service**). Binary frame arrives → `ImageSrc::rgba` → rendered natively on GTK/AppKit/Win32/GPUI.
5. **Zoom (`100% → 250%`):** Layout scales current GPU texture immediately (120 Hz, never blank). After ~80–100 ms settle, `gen` increments, old renders cancel (`StopRender`), and viewport switches to `1024×1024` visible regions above 4 Mpx. Old zoom textures drop immediately via `insert_transient`.
6. **Search (`Cmd/Ctrl+F`):** Sends `find { query, threads: 2, buildIndex: false, maxMatches: 10000 }`. Streams lightweight `{ page, range, preview }` JSON hits; fetches highlight rects only for visible pages and paints them as vector overlays (zero page re-renders).
7. **Select & Copy:** `<RasterView>` fetches `text_layout` for visible pages (~150 KiB each), performs pointer hit-testing and selection highlight painting locally in Rust at 120 Hz (zero JS/IPC on drag), and copies reading-order text on `Cmd/Ctrl+C`.
8. **PDF → Markdown (Agent Context):** Command `pdf.exportMarkdown` invokes `darkline/reader-export` (pure geometry, zero ML models, ~10 MiB transient) to open Markdown in a new buffer or clipboard.
9. **Hidden / Closed:** Hiding the tab unmounts all `<RasterView>` bitmaps immediately and shuts down `scode-pdf` after 30 s. Closing the tab unmounts bitmaps, closes the socket, and reaps `scode-pdf` within **≤ 250 ms**. **Total peak on 2560×1440: ~28–63 MiB app + ~30–70 MiB `scode-pdf`; post-close: 0 B service, baseline app RSS within 1 s.**

---

## 8. Hard Performance & Resource Budgets (Acceptance Gate)

All memory gates measure **combined app PSS delta + service PSS** (never sidecar `VmHWM` alone).

| Metric | Budget (Hard Gate) | Measurement Method |
|---|---|---|
| **Installed, never opened** (all viewers + services) | **0 processes, 0 threads, 0 wakeups/s**; ≤ 1 MiB total app RSS delta | `pgrep -f scode-`; `/proc/<pid>/task`; RSS diff with/without registration |
| **Viewer / service open, idle 5 s** | **0.0% CPU, 0 wakeups/s** (both app and service) | Voluntary context-switch delta + `perf stat -e task-clock` over 60 s |
| **Hidden viewer tab** (after 30 s) | **0 processes, < 1 KiB** retained state | Tab switch trace + `pgrep` |
| **Image Viewer (4K PNG, fit-to-window / 100%)** | **≤ 20 MiB / ≤ 100 MiB** app PSS delta | `/proc/<pid>/smaps_rollup` PSS |
| **PDF Viewer (2560×1440 / 4K window)** | **≤ 150 MiB / ≤ 200 MiB combined** (app PSS delta + `scode-pdf` PSS) | Combined PSS across both PIDs |
| **PDF Latency (first page / zoom-to-sharp)** | **≤ 400 ms / ≤ 300 ms p95** (text page) | Trace click/zoom settle → presented frame |
| **Light C3 services (Archive / 150-repo Git)** | **≤ 30 MiB / ≤ 50 MiB** service PSS | Service PSS on scripted workload |
| **Close teardown (20 consecutive open/close cycles)** | Service gone **≤ 250 ms**; app PSS within **≤ 5 MiB** of baseline in **≤ 1 s**; **zero upward trend** | Automated 20× open→render→close PSS trace |
| **Hostile PDF / Image resilience** | Zero IDE crash; child hard-capped at **≤ 256 MiB** (`memtag` + cgroup); OOM/timeout returns error banner | Darkline 14 `fuzz/` regression seeds + synthetic 100 MP PNG bomb + runaway mock service |

---

## 9. Resolved Decisions Register (Closes Items 54–71)

All extension, viewer, and packaging decisions are **finalized here**—zero open owner blockers remain before W89.

| # | Decision | Final Resolution |
|---|---|---|
| **54** | App ID & trust roots | App ID: **`dev.nsh.scode`**. Defer creating `.nshpkg` `extensions.roots` until C2-OTA is actually needed. When created, owner holds offline Ed25519 root key; **strictly first-party** (split release keys: `.app`, `.ext.*`, `.service.*`). **Third parties never sign `.nshpkg`.** |
| **55** | OTA for scode's own TSX | **Off by default** (honors PRD 110 §7 zero startup network). Manual opt-in on Linux/direct installs later; store channels use store updates. |
| **56** | Document edit consent | First-party C1/C2 code edits via ADR-0013 `EditorDocument::edit` (atomic undoable `EditBatch`) without prompts. C3 services & C4 WASM have **no document write in v1**; future write requires declared capability + explicit consent receipt. |
| **57** | ACP agents panel | **Deferred until after viewers & core services.** Uses `lane` `acp_wire` + TLA+ specs, **zero warm pool**, user-started CLIs (`Claude Code`, `Codex`, `Gemini`, `opencode`), gated by workspace trust + dedicated security review. |
| **58** | Vim mode | **Yes—opt-in, default off, C1 pure Rust crate (`scode-vim`)** adapted from `nsvim/editor-core` directly over `EditorDocument` (KiB, 0 threads, 0 I/O, never TSX). |
| **59** | PDF v1 scope | **View (whole-page + 1024 px tiled zoom), search, text select/copy, outline, PDF → Markdown export (`reader-export`).** Defer OCR (separate downloadable `scode-ocr` at 200 dpi / 2 threads later), signatures, forms, `reader-3d`. |
| **60** | DB client | **Not now** (`datum` is unlicensed; future standalone `scode-db` SQLite-first). |
| **61** | C4 third-party WASM timing | **M4 (post-viewers)**, per ADR-0005 (`wasmtime`, `wasm32-wasip2`, lazy `scode-ext-host`). Reuse `CapabilityCode` + `PreviewData` types from W92. |
| **62** | Performance & resource budgets | **Locked to §8 above** (combined app + service PSS, 0.0% idle-open CPU, 20-cycle teardown test). |
| **63** | Platform order | **Linux first** for C3 services (`Landlock` + `seccomp` + `cgroup v2` + `memtag`); **run Pixel Spike S10 on both Linux (GTK) and macOS (AppKit)**; Windows (Job Object + AppContainer) once protocol stabilizes. |
| **64** | Meaning of "on-demand" | **On-demand execution always** (0 idle); **unified `ServiceLocator`** supports both bundled sibling binaries (`services/`, offline-first for core services) and future Ed25519-signed downloadable `.scsvc` bundles (`<data_dir>/services/`, for heavy optional packs like OCR/RAW/DB). |
| **65** | PRD 010 scope | **Amended:** Image Viewer and PDF Viewer added as P1; F-34 Binary Guard routes through `classify()`. |
| **66** | `START-HERE.md` gate (item 52) | **Opened** for Spike S10 + minimal shell/bridge + viewers. |
| **67** | Untrusted workspaces (F-78) | **Amended:** First-party FD-only read-only sandboxed C3 viewers are allowed in untrusted folders (zero workspace code execution). |
| **68** | In-app image decode risk | **Accepted for v1** (standard NSH `<Image>` behind 64 KiB header & 24 MP/64 MiB guard, recorded in PRD 110); optional `scode-img` override available. |
| **69** | `nsh.json` `capabilities` | **Explicit minimal capabilities from commit 1** (never omit `capabilities`, avoiding ambient network access; amends PRD 080 §9). |
| **70** | Sidecar packaging & ADR-0009 GPUI | Standalone packaged builds target **GTK 4 (Linux) / AppKit (macOS) / Win32 (Windows)** (`nsh package` refuses `--target gpui` per `docs/dev/gpui.md`). Sidecar binaries are copied beside the app and signed/notarized in a post-`nsh package` step until upstream NSH adds native helper bundling. |
| **71** | License & code hygiene | **MIT / Apache-2.0 only.** Reject `datum` code (unlicensed), `giallo` (94 MiB, EUPL-1.2), unverified `unrar-rs`/Psychoscript, all upstream polling loops, and all caches that outlive their feature. |

---

## 10. Implementation Roadmap (Ready to Execute)

Build rule on `usr1` (11 GB RAM, no swap): compile **one workspace at a time** with `CARGO_PROFILE_DEV_DEBUG=0`.

| Wave | Scope | Concrete Deliverables | Exit Gate |
|---|---|---|---|
| **W89 — Pixel Spike S10** *(3–5 days)* | Prove the riskiest link first—zero PDF/Git code yet. | Extend `research/probes/w29-bind/spike` on pinned NSH fork (`654a176`): dummy child sends synthetic `1224×1584` straight-RGBA8 frames over `scode-ipc/v1` local socket → Rust `<RasterView>` (`ImageSrc::rgba`). Test on Linux GTK (and macOS if available). | Frame received → presented **≤ 16 ms p95**; 20× open/close RSS returns within **≤ 5 MiB in ≤ 1 s**; decide whether GTK `glib::Bytes::from_owned` fork patch is needed; verify 32 MiB image budget does not thrash icons. |
| **W90 — Minimal Shell, Bridge & Router** *(1–2 weeks)* | Stand up the NSH host app and fix binary file routing. | Create `nsh.json` (explicit minimal `capabilities`), `src/App.tsx`, `ext/scode-native` (`W42-bridge-plan.md` + ADR-0013 `EditorDocument` + `<RasterView>`), `ViewerRegistry`, hidden-tab unmount hook, and `scode-app::classify()` (≤ 64 KiB). Binary Info Card as first registered viewer. | Folder opens, Editor types/saves, 400 MB binary file opens instant Info Card without reading > 64 KiB (`open_document` never called). |
| **W91 — Image Viewer** *(≤ 1 week)* | First user-visible on-demand feature, zero sidecar. | Wire C2 Image Viewer: 64 KiB `imagesize` guard, > 24 MP / > 64 MiB confirm card, NSH `<Image>` fit/zoom + `imageRendering: pixelated` > 100%, `.svg` Editor + Preview toggle, `budget().clear()` on close. | 4K PNG, WebP, SVG, animated GIF, 100 MP bomb guard, truncated file; passes §8 RSS & 20-cycle teardown gates. |
| **W92 — `crates/scode-service`** *(1–2 weeks, parallel with W91)* | Reusable pure-Rust service host crate + TLA+ model. | `scode-ipc/v1` binary framer, `ProcessSupervisor` (self-exiting reaper, never-replay, sticky quarantine, generation cancellation), `ServiceLocator`, `PlatformSandbox` trait + Linux FD-only self-sandbox (`Landlock` + `seccomp-bpf` + `cgroup v2`), `specs/tla/ServiceLifecycle.tla`. | Fault suite (hang, length lie, flood, crash, ignored EOF, orphan check) passes 100%; TLC passes; **0 idle processes/threads/wakeups**. |
| **W93 — PDF Viewer (`services/scode-pdf`)** *(2–3 weeks)* | Prove the full C3 visual pipeline end-to-end. | Separate Cargo workspace wrapping darkline `reader-core` + `hayro` patches + `reader-export` + `memtag` 256 MiB ceiling (no OCR/ops/gpu/mcp/js). Whole-page + 1024 px tiled zoom, lazy 2-thread search, Rust-side 120 Hz text select/copy + a11y labels, outline, PDF→Markdown export. | Passes §8 combined PSS, latency, 20-cycle teardown, darkline 14 `fuzz/` seeds, and hidden-tab 30 s shutdown gates. |
| **W94 — Packaging & Cross-Platform** *(1–2 weeks)* | Release packaging + Windows/macOS parity. | Post-`nsh package` sibling service bundling & signing (Linux archive, macOS notarized nested helpers, Windows Job Object + AppContainer); nightly CI §8 budget suite. | Clean packaged builds install and run offline with 0 startup network calls (socket audit). |
| **W95+ — Modular Feature Waves** | Plug into the exact same `scode-service` / `ViewerRegistry` / `crates/` rails. | 1. `services/scode-archive` (ZIP) & `services/scode-img` (> 24 MP / PSD / RAW / TIFF / HEIC).<br>2. `services/scode-git` (`gitublo` + `notify`, 0 polling).<br>3. `crates/scode-vim` (C1 pure Rust `nsvim/editor-core`, Editor key hook).<br>4. `services/scode-acp` (`lane` `acp_wire` + TLA+, 0 warm pool, security review).<br>5. **M4:** `crates/scode-ext` + `scode-ext-host` (C4 `wasmtime` `wasm32-wasip2`, darkline capability algebra + VeloFiles consent receipts, PRD 070 `todo-highlight` gate).<br>6. Optional **C2-OTA `.nshpkg`** only when out-of-band first-party UI updates are needed. | Every wave ends with §8 closed → open → closed PSS, CPU, and wakeup verification. |
