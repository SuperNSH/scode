# W56 — `w56-nsh010-web`: WebGPU in browsers and what "Supercode on the web" would take

Depends on: W56 common; `docs/dev/gpu-views.md`, `docs/dev/shaders.md`, `docs/dev/web.md`, `docs/dev/platforms.md`,
`docs/dev/browser-js-size.md`, `docs/dev/embedding.md`, `docs/dev/canvas.md` (read at the tag); `crates/nsh-platform-web/**`,
`crates/nsh-gpu/**`, `crates/nsh-js/**` commits `d972f1e..v0.10.0` (31).

1. **What 0.10's WebGPU support is, precisely**: renderer path on the web target (WebGPU first, fallback?), which
   views use it (`gpuView`), how a TSX app targets the browser (`nsh run --target web`? `nsh build`? wasm toolchain:
   wasm32-unknown-unknown / wasm-bindgen / wasi?), browser requirements, and what the Wasm FFI changes
   (#6290, #6289, #6291) do for a JS↔Rust app like ours. Quote `file:line`.
2. **Try it**: in a scratch copy under `$HOME/cache/w56-web/` build and (if a headless browser exists on this box —
   check `which chromium chromium-browser google-chrome firefox`; if none, say so) run the minimal web target with a
   `gpuView`; record build time, artifact sizes (`browser-js-size.md` budgets), and whether the toolchain is present
   (`rustup target list --installed | grep wasm`). Label everything you could not run.
3. **Supercode on the web — feasibility, honestly**: which of our crates compile for `wasm32-unknown-unknown`
   (check each crate's dependencies: `notify` (inotify), `tokio` process/runtime features (LSP server spawn),
   `std::process`, `tree-sitter` (C, wasm-capable?), `ropey`, `memchr` SIMD, `fff-search`, `zlob`), what a browser
   IDE would lose (local LSP servers, filesystem watcher → needs a service/OPFS/FSAccess API), and what subset
   would run (scode-doc, scode-proto, scode-syntax? scode-search?). Produce a table: crate → wasm-buildable (try
   `cargo check --target wasm32-unknown-unknown -p <crate>` if the target is installed; else by dependency
   inspection) → blockers → what it means for PRD 0009/130.
4. **Benefits for the desktop app regardless**: WebGPU rendering on desktop (`nsh-gpu`), shader views, the Wasm FFI
   batching (does the desktop mixed host use the same `nsh-js` path? — if so, #6290/#6289 reduce our bridge cost).
Deliver per the common brief; "For the owner" states whether a web target is a milestone item or a research item.
