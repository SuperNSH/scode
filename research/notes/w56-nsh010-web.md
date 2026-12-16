# W56 — w56-nsh010-web: NSH 0.10 WebGPU/web target and Supercode-on-the-web feasibility

| | |
|---|---|
| Task | `w56-nsh010-web` — DONE |
| Baseline → target | `d972f1e` → `v0.10.0` (`138a434c0`, 224 commits) |
| Read | `docs/dev/{gpu-views,shaders,web,platforms,browser-js-size,embedding,canvas}.md` + diffs; `crates/nsh-gpu/**`, `crates/nsh-platform-web/**`, `crates/nsh-js/**` commits; scode `Cargo.toml`/crates, ADR-0009/0013, PRD 010/080/130, W41/W42/w29 notes; probes `research/probes/w56-nsh010-web/` |
| Environment | Linux x86_64; rustc 1.100.1; wasm32-unknown-unknown; clang 19.1.7, llvm-ar-19; Node 20.19.2; Bun 1.4.5; system wasm-bindgen 0.2.125, scratch 0.2.129; no chromium/firefox on PATH, Playwright cache has chrome-headless-shell 153 |

## 1. What 0.10's web GPU support is

- **Renderer path:** `96cbfff9b` (#6074) adds wasm32 `crates/nsh-gpu/src/web.rs`: WebGPU only (`Backends::BROWSER_WEBGPU`, `is_browser_webgpu_supported`, high-performance adapter, all adapter features/limits, uncaptured errors warned) — `crates/nsh-gpu/src/web.rs:317-352`. **No WebGL fallback:** no WebGPU/adapter/device logs once, sets `Device::Unavailable`, and the view keeps its own style and children — `web.rs:122-135`, `crates/nsh-platform-web/src/gpu.rs:27-48`, `docs/dev/gpu-views.md:88`. Shader views are a separate WebGL 2 path — `docs/dev/shaders.md:280-289`.
- **Views using it:** only `GpuView`/`gpuView(name, spec)`; the shim makes `gpuview` with `component=name`, own props `$name`, `onNativeEvent`, children over it — `crates/nsh-platform-web/web/browser/scope.js:80-96`; generated `bootstrap.js:6920-6939`. The renderer comes from the app's Rust crate `GpuRegistry::gpu_renderer` — `crates/nsh-gpu/src/lib.rs:407-428`; `renderer_source` installs the thread-local runtime — `lib.rs:391-399`, `crates/nsh-core/src/gpu.rs:50-102`. Apps without a renderer source link no wgpu and the view draws nothing of its own — `nsh-core/src/gpu.rs:50-54`, `nsh-platform-web/src/gpu.rs:27-48`.
- **Wasm main-thread runtime:** no render thread; device requested once asynchronously; due views render inline on `requestAnimationFrame`; `GpuWaker::wake` marks dirty and schedules one frame; `on_gpu_done` maps to `on_submitted_work_done` — `crates/nsh-gpu/src/web.rs:5-11,112-137,210-227,258-314,356-403`. Canvas prefers `Bgra8Unorm`/`Rgba8Unorm`, premultiplied alpha, configured on resize, redraws immediately after a size change — `web.rs:181-206,229-256,484-499`.
- **Page side:** `op_gpu` inserts `<canvas class="nsh-fill nsh-shader nsh-gpu">` first among children and maps node id → canvas per player in `wasm.memory.__nshGpuCanvases` — `crates/nsh-platform-web/web/nsh.js:5528-5594`, `nsh-gpu/src/web.rs:105-110`. `ResizeObserver` (`devicePixelContentBoxSize` × zoom) calls `nsh_gpu_size`; `IntersectionObserver` calls `nsh_gpu_visible` — `nsh.js:5545-5579`, `nsh-platform-web/src/gpu.rs:107-122`. Follow-ups: `5af194194` (#6142) per-player canvas map; `917a12b9b` (#6141) drop canvases on player stop/replace and clear views — `nsh.js:3045,5582-5594`, `nsh-gpu/src/web.rs:406-411`.
- **Animated props:** implemented despite the stale doc row: `MountItem::ComponentPropSlots` → `gpu::set_slots`, `AnimationProp::ComponentSlot` → `gpu::set_animated`, applied via `GpuRenderer::set_animated_number/color` — `nsh-platform-web/src/encode.rs:1889`, `src/animation.rs:631-635`, `src/gpu.rs:74-105`, `nsh-gpu/src/web.rs:464-482`; `docs/dev/gpu-views.md:88` still says "in progress: no animated props yet".
- **Targeting the browser:** `nsh package --target web` writes a static site; `nsh run --target web` serves the dev page (prints its address, opens no browser); `nsh test --target web` drives headless Chrome/Edge/Chromium; `nsh build` only builds a bundle/ES module — `docs/dev/web.md:173-176,199-204,247-250,463-464`; `website/docs/web.md:13,56-57,368`. The browser runtime is Wasm `wasm32-unknown-unknown` built with `--profile web` (`opt-level="z"`, fat LTO, strip, panic=abort) — `Cargo.toml:837-844`, `crates/nsh-cli/src/runtime.rs:445-474,494-579`; TSX runs on the browser's JS engine, no QuickJS/`nsh-js` — `docs/dev/web.md:8-11`, `crates/nsh-platform-web/src/lib.rs:7-10`, `docs/dev/browser-js-size.md:50-54`. A Rust crate builds the app's own cdylib runtime; wasm-bindgen CLI exact `0.2.129` is required only when the module calls JS through wasm-bindgen — `docs/dev/web.md:488-522`, `crates/nsh-cli/src/bindgen.rs:31-37,248-257`; `wasm32-wasip1` is only for `nsh-platform-web` unit tests under Node WASI — `docs/dev/web.md:186-193`.
- **FFI #6290 `2840558e1`:** direct `nsh_browser_read/write` exports replace boxed invoke(45) dispatch — `crates/nsh-platform-web/src/browser/mod.rs:571-603`, `src/browser/reactive.rs:227-253`, `web/browser/values.js:196-206`, `web/browser/reactive.js:44-84`; `hasError` tracked directly removes per-call exception polls — `values.js:39,242-253,454`; builtin slots <4 skip retain/drop — `src/browser/values.rs:22-35,43-48`. PR reports 4.2× on 50k write+read, 9.7× fewer FFI calls (box unspecified, not reproduced).
- **FFI #6289 `47f1c04c2`:** non-empty arrays/objects cross as UTF-8 JSON in one call: op 53 `JSON.parse` from linear memory, op 54 bounded serializer (depth 64, entry cap, lone-surrogate sanitization, getter evaluated once, retry buffer) — `web/browser/values.js:292-328,482-502`, `src/browser/values.rs:82-107`, `src/browser/bindings.rs:491-505`, `src/browser/protocol.rs:1124-1132,1133-1158`. PR reports 21× Rust→JS and 4.1× JS→Rust on 500-row payload (box unspecified, not reproduced).
- **Selection #6291 `ea682a7c8`:** avoids full-DOM runs/`getComputedStyle` per `selectionchange`: hidden class set and span `_styleClass`, memoized ancestor/rect cache, reverse-sibling `_markerFor`, range-scoped `_runsForRange`, one shared `areaSelectionChanged` pass — `web/nsh.js:1068-1086,4417,4478,12854-12990,13246-13291`. PR reports 30.5× on a 1000-item list (box unspecified, not reproduced).
- **Net for a JS↔Rust app like ours:** these three cut Wasm↔JS bridge and DOM work only in the browser runtime; they do not change the desktop mixed host's QuickJS `nsh-js` bridge.

## 2. Try it (scratch `$HOME/cache/w56-web/`; commands/timings in `research/probes/w56-nsh010-web/build-summary.md`)

| Step | Result |
|---|---|
| Build CLI | First `cargo build -p nsh-cli` failed exit 101 after 302s in `nsh-base` rustc (no diagnostic; sibling memory load). Retried with `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0`: **exit 0, 226s** (available 5723 MiB) |
| Package fixture | `./target/debug/nsh package tests/web/gpu-view --target web -o ...`: **exit 0, 484s** (Rust crate 1m09s, App 25ms, web runtime 6m24s, wasm-bindgen 0.2.129 1.9s, package 8.9s, site 6.4 MB) |
| Sizes (node `package-size.mjs --require-browser --brotli-budget=5000000`) | **exit 0**: total raw **5,751,534** / gzip **2,207,135** / brotli **1,694,233**; wasm raw 5,206,259 / gzip 2,019,212 / brotli 1,529,959; 39 files (`size-gpu-view.json`). Under the 5 MB Brotli ceiling, above the 1 MB goal (`docs/dev/browser-js-size.md:22-27,66-71`) |
| Browser run | No `chromium`/`chromium-browser`/`google-chrome`/`firefox` on PATH; used cached Playwright `chrome-headless-shell` 153 via probe. `navigator.gpu=true`, GPU `<canvas.nsh-gpu>` created, `drawn #ff0000` → click → `drawn #00ff00`. **Screenshot pixels stayed white** because headless Chromium logged `Could not find SharedImageBackingFactory ... WebgpuSwapChainTexture` / uninitialized SharedImage; same with `--enable-unsafe-swiftshader --use-angle=swiftshader` (`gpu-probe.json`, `gpu-probe-swiftshader.json`). **Pixel presentation unverified on this box** |

## 3. Supercode crates on `wasm32-unknown-unknown` (checked in scratch copy; target installed)

| Crate | Wasm check | Blockers / why | What it means for PRD 0009/130 |
|---|---|---|---|
| `scode-proto` | **PASS** 7s | none (serde/smallvec/thiserror) | portable DTO layer |
| `scode-doc` | **PASS** 2s | none: ropey 1.6.1 SIMD is x86/aarch64-only (`str_indices/src/byte_chunk.rs:1-15`), memchr has wasm32 paths | rope/coords/diff/highlight data portable |
| `scode-syntax` | **PASS** 4s | tree-sitter 0.27.3 C has `src/wasm-stdlib` and build.rs wasm branch (`tree-sitter-0.27.3/binding_rust/build.rs:30-73`); needs clang + wasm headers from tree-sitter-language | highlighter core can run in browser |
| `scode-languages` | **FAIL** 2s as-is; **PASS** 2s with CFLAGS workaround | `tree-sitter-rust` 0.24.2 / `tree-sitter-json` 0.24.8 build.rs compile `parser.c` without wasm include → `stdlib.h` missing; adding `-I.../tree-sitter-language-0.1.9/wasm/include` compiles (link untested) | Rust/JSON packs need grammar build fix (likely generator/build-script update) |
| `scode-workspace` | **PASS** compile 3s | falls back to notify `PollWatcher` (`notify-9.0.0-rc.8/src/lib.rs:637-648`), but no inotify; `std::fs`/`std::thread` unavailable at runtime in browser (`fs.rs:16`, `watch.rs:1044-1112`); needs FSAccess/OPFS + host sync service | no local filesystem/watch; new browser FS backend needed |
| `scode-index` | **FAIL** 10s | default `fff` → `fff-search` 0.12 → heed/lmdb-master-sys C fails (`sys/types.h` missing); fff also libc/memmap2/rayon/notify/tempfile; `zlob` feature not enabled and needs zig (absent, `Cargo.toml:60-61`, fff `Cargo.toml`); `--no-default-features` fails unresolved `crate::err` at `scode-index/src/ignore_engine.rs:10` | fff/LMDB index cannot run in browser; IgnoreIndex/browser scan only after fixes |
| `scode-lsp` | **FAIL** 4s | tokio feature set `process`/`rt-multi-thread`/`io-util` (`Cargo.toml:75-80`) → mio 1.2.6 48 errors; spawns `tokio::process::Command` + `std::process::Stdio` (`server.rs:962-975`); app owns multi-thread tokio runtime (`scode-app/src/lib.rs:173-176`) | local LSP servers lost; needs remote/LSP-over-WebSocket service (or WASM server) |
| `scode-search` | **FAIL** 2s (inherits index LMDB) | own code also uses `std::fs` (`text.rs:69-70`, `structural.rs:1319-1329`), `std::thread` pools (`pool.rs:269,291`, `text.rs:1096-1105`), grep-searcher/memmap2 stub, ast-grep/tree-sitter grammars | text/regex/structural algorithms portable but need FS abstraction + worker/single-thread design |
| `scode-app` | **FAIL** 4s (inherits index/LSP/languages) | plus `Builder::new_multi_thread` (`lib.rs:173-176`), workspace `LocalFs`; no process/thread/filesystem | full headless core not browser-ready; subset needs remote LSP + browser FS/index |
| `scode-bench` | **FAIL** 8s (inherits scode-app) | plus `std::process`/`std::fs` fixtures | not a browser target |

- **Browser IDE loses:** local LSP process spawn, inotify watcher, arbitrary local FS + sync file APIs, git/trash/temp/process, tokio multi-thread/rayon threads, LMDB mmap, C libs without wasm stubs (4 GiB wasm memory ceiling).
- **Subset that can run now:** `scode-doc` + `scode-proto` + `scode-syntax` (+ `scode-languages` after grammar build fix) = editor/document/coordinates/diff/highlighter. Find-in-document/search algorithms need a browser FS source and single-thread/worker pool; full `scode-app` needs a new FS backend (FSAccess/OPFS), watcher sync service, browser index, and remote LSP.
- **PRD 0009/130:** ADR-0009 says "Web/TUI remain test/demo surfaces only" (`docs/adr/0009-desktop-backend.md:41`); PRD 010 lists Web as "test only ... no product support" (`docs/prd/010-product-scope.md:206`); roadmap M1–M6 has no web milestone (M4 WASM is wasmtime extension host, not browser: `docs/prd/130-roadmap.md:70-73`). A web Supercode is a new research/prototype item, not a milestone.

## Benefits Supercode

| Feature | What it gives us | ADR/PRD/wave it changes | Confidence |
|---|---|---|---|
| `nsh-gpu` WebGPU (web) `96cbfff9b` (#6074), fixes #6141/#6142; Android `c82153318` (#6045) | Web parity for GPU views; native desktop GPU views already existed at `d972f1e` (0.10 adds web rows + Android VulkanGuard). Could drive minimap/plots later | PRD 080 §2/§10; `nsh-skia`/`nsh-webgpu` needs post-M1 ADR + size/platform budget (`prd/080-ui-nsh.md:70`) | high |
| Shader views (WebGL2 web, wgpu native) | Effects/transitions/fills across platforms; desktop shader path unchanged in 0.10 except Android `c82153318` (#6045); no need web target for desktop | PRD 080 §10 (no blur/backdrop filters); no M1 need | high |
| #6290/#6289 Wasm FFI | Only `nsh-platform-web` browser bridge (`crates/nsh-platform-web` is `#![cfg(target_arch="wasm32")]`, `src/lib.rs:27-29`); desktop mixed host uses QuickJS `nsh-js`, not modified by these commits | No desktop change; W42/PRD 080 bridge unchanged | high |
| #6291 selectionchange optimization | Web player only; faster browser selection events to Rust; no desktop effect | Web target only | high |
| #6257/#6307/#6084 reactive batching/liveness | Shared core + `nsh-js` for desktop mixed host: handler batches, linkedSignal/async computed/Loading, slot liveness across compaction | PRD 080 §4 state/data flow, W42 bridge; M1/M2 | high mechanism, no Supercode measurement |
| #6298 quickjs-jit 0.15.0 | Desktop QuickJS VM upgrade (`Cargo.toml:277`); no Supercode benchmark | PRD 080 perf | medium (unmeasured) |

## Risks / breaking

| Risk / change | Impact | Mitigation |
|---|---|---|
| No WebGPU/WebGL fallback for `gpuView` | Browsers without `navigator.gpu` show only view style/children; logs once; no canvas renderer | Detect/communicate; test target browsers; only use GPU views where WebGPU is required |
| Web GPU fixture toolchain/size | Requires app Rust crate + `wasm-bindgen-cli 0.2.129` exact (system had 0.2.125); wgpu linked only if renderer source exists (#6074); 6.4 MB site / 1.69 MB Brotli code (over 1 MB goal, under 5 MB ceiling) | Pin toolchain in CI; keep GPU views off default web paths unless needed |
| Headless browser WebGPU verification | Headless shell created canvas/events but failed SharedImage compositing; pixels unverified; PR #6074 tested only Chromium 159 with WebGPU enabled | Verify on a real GPU browser/CI target before relying on web GPU views |
| Docs/implementation drift | `gpu-views.md:88` says "no animated props yet" but code implements slots/animation | File upstream doc fix; trust code/tests |
| #6290/#6289/#6291 are browser-only | Adopting them does not lower desktop QuickJS mixed-host bridge cost; desktop host is `nsh-js` | Do not budget desktop gains from these; measure nsh-js separately |
| Scode web port blockers | fff/LMDB C, tokio process/multi-thread, std::fs/thread/watch, tree-sitter grammar build scripts; no local LSP/watcher in browser | Scope browser work to portable subset or remote-service architecture with new ADR |
| v0.10 reactive changes in desktop | Handler batching/liveness changes may alter event timing/order; linkedSignal/Loading are new APIs | Run Supercode bridge/tests when pinning v0.10; no compat regression expected for existing TSU APIs |

## For the owner

- **Web target is a research/demo item, not a milestone:** ADR-0009:41 and PRD 010:206 exclude it, PRD 130 has no web milestone; keep it out of M1–M6.
- **If pursuing Supercode on the web**, approve a new post-M1 ADR scoped first to `scode-doc` + `scode-proto` + `scode-syntax` (+ fixed grammar build) with a browser FS (FSAccess/OPFS), watcher service, and remote LSP; full `scode-app`/fff/LSP port is a separate multi-wave effort.
- **For the desktop app**, adopt v0.10 for the shared reactive/core fixes (#6257/#6307/#6084) and QuickJS 0.15 (#6298); do not expect #6290/#6289 to speed up the desktop QuickJS bridge.
- **For GPU/shader work on desktop**, `nsh-gpu` and shader views already exist at `d972f1e`; treat web GPU as optional demo parity only, gated by a post-M1 size/platform ADR (PRD 080:70).
- **Toolchain:** require `wasm-bindgen-cli 0.2.129` (and clang/llvm-ar) for web packages with Rust crates/GPU views; document the 6.4 MB fixture size vs the 5 MB ceiling/1 MB goal.
