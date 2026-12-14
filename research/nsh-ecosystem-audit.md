# NSH ecosystem deep audit — what scode should adopt, vendor, or avoid

| | |
|---|---|
| Status | Research complete — input to PRD revision, not a spec |
| Owner | Research (Track I) |
| Last updated | 2026-12-14 |
| Depends on | `research/briefs/I-nsh-ecosystem.md`; scode `docs/prd/040-editor-substrate.md`, `docs/prd/100-performance.md` |
| Scope | `references/nsh`, `nsh-compat`, `nsh-perf-bench`, `nsh-longbridge`, `gpui-kit`, `gpui-fast`, `rust-i18n`, `skia`, `webgpu`, `starter`, `widgets` (all shallow clones) |

## 0. Method and labels

- **[verified]** — read in the cited file at the cited line in this checkout.
- **[claim]** — upstream README/docs claim; not re-measured for scode.
- **[measured-in-repo]** — a number published in that repo with a stated method/hardware;
  reproducible in principle, but not reproduced here and often on different versions/hardware.
- **[judgment]** — recommendation for scode.
- All clones are shallow (`git rev-list --count HEAD` = 1, **[verified]**), so "last activity"
  below is the HEAD commit date only. No commit-rate, issue, or maintainer claim is made.
- Versions below are the checkout's manifests, which sometimes disagree with READMEs
  (flagged where found). That disagreement is itself evidence: pin manifests, not prose.

**Headline findings**

1. NSH 0.9.0 already contains the editor scode planned to wrap, plus two harnesses:
   in-tree `#[ignore]`d 200k-line benches/tests and a finance-specific cross-stack
   harness (`nsh-perf-bench`). The second is a methodology donor, not a drop-in editor bench.
2. Nothing is frozen yet in `nsh-compat` (`README.md:22`: "No release is recorded yet:
   nothing is frozen" **[verified]**), so scode must pin NSH exactly and treat 0.9.x as
   pre-contract despite the 0.9.0 release.
3. `gpui-fast` is NSH's optional GPUI backend already **[verified]** (`references/nsh/Cargo.toml`
   excludes `crates/gpui` as "a workspace of its own"); `gpui-kit` is a viable Rust-host
   spike, not a second UI layer for a TSX workbench.
4. No SuperNSH repo should be an MVP dependency. `starter` is a pattern mine, `skia`/`webgpu`
   are post-MVP spikes behind NSH's built-in Canvas/`nsh-gpu`, and `widgets` is out of scope.
5. `nsh-longbridge` (styled layer over `nsh/base`) and `rust-i18n` are the only plausible
   near-term dependencies — both with pinning conditions stated in §6–§7.

---

## 1. NSH repo map, and the `Editor`

### 1.1 Workspace shape **[verified]**

`references/nsh/Cargo.toml:19-21` — workspace version `0.9.0`, edition 2024, `rust-version = "1.97"`,
Apache-2.0. Members are `crates/*` plus selected examples/tests; `crates/gpui` is excluded
(`Cargo.toml:9-12` in the workspace head) because the GPUI backend is built separately.

| Group | Crates (directory = crate unless noted) | Role for scode |
|---|---|---|
| Core | `nsh-core`, `nsh-engine`, `nsh-js`, `nsh-macros` | Shadow tree/styles/layout, engine thread, QuickJS host — consumed via backend, not directly |
| UI behavior | `nsh-base` | **The dependency that matters**: `Editor`, `DockArea`, `Tree`, menus, `DiffView`, `DataTable`, `Terminal`, `RichEditor`, `Plot` |
| Platforms | `nsh-platform-{macos,linux,windows,ios,android,web,tui,apple}` | Native-first backends (ADR-0009 primary path) |
| GPUI | `crates/gpui/{nsh-platform-gpui,nsh-gpui-host}` | Optional GPUI backend; own workspace, shares `target/` |
| GPU | `nsh-gpu` | App-written wgpu renderers per view (`src/lib.rs:4-7`: prepare/set_prop/render) |
| Toolchain | `nsh-cli`, `nsh-bundler`, `nsh-package`, `nsh-updater`, `nsh-dev`, `xtask` | Build/package/sign/update; `cargo run` = gallery via xtask |
| Hosts | `nsh-{macos,linux,windows,ios}-{host,app}` | Dev hosts vs release runners (no dev features in `-app`) |
| Misc | `nsh-extra`, `nsh-i18n`, `nsh-icon` (external), `nsh-testing` | nshm modules, language data + `rust-i18n` bundle reading, headless test driver |

Examples (`references/nsh/examples/`): `bench/` (component screens, see §1.3), `counter`,
`desktop`, `embed-gpui`, `embed-ios`, `embed-android`, `embedded`, `gallery`, `gallery-rs`,
`hopper`, `post-editor`, `rust-exports`, `tasks`, `tasks-rs`, `tray` **[verified]**.
Tests: `tests/compat/{cases,rust,examples}` at repo root plus per-crate tests (notably
`crates/nsh-base/tests/base/`, §1.3). Docs: `docs/dev/*.md` (45+ files incl. `editor.md` at
559 lines, `compatibility.md`, `performance.md`, `gpui.md`, `canvas.md`) and `website/`.
Scripts: only `scripts/bench-compare.py` and `scripts/wasm-size.py` **[verified]** — i.e.
NSH's own perf discipline lives in docs + ignored tests, not a standalone harness (§2).

### 1.2 What the `Editor` is and depends on

- Location: `crates/nsh-base/src/editor/` (~31,800 lines across 27 files **[verified by wc]**),
  feature-gated: `editor = ["dep:ropey","dep:imara-diff","dep:unicode-linebreak","dep:regex-cursor","dep:regex-syntax"]`
  (`crates/nsh-base/Cargo.toml:17` **[verified]**); `highlight` adds syntect/two-face (`:25`),
  with Onig regex on native builds noted as ~20× faster grammar compile than fancy-regex (`:73-75` **[claim]**).
  Both features are in `nsh-base` defaults (`:16`: `default = ["editor","highlight","plot","rich-editor","term"]`).
- Self-description (`editor/mod.rs:1-11` **[verified]**): "a code editor (`nsh/base`), the port of
  GPUI Kit's `Editor` to NSH's primitives"; draws text itself as display rows, owns a rope model,
  selections/multiple carets, commands, undo, display map (tabs/wrap/folds), incremental highlighting,
  search, diagnostics, decorations; typed text/IME via a native text input at the primary caret.
- Public surface is re-exported from `editor/mod.rs:44-64` (completion, data/diagnostics/decorations,
  definitions, highlighter trait, hooks, languages, parts) and from `nsh-base/src/lib.rs:295-304`
  (`Editor`, `EditorApi`, `EditorProps`, `EditorPart`, …) **[verified]**. Design map:
  `docs/dev/editor.md:11-42` **[verified]** — one row per module (`buffer.rs` ropey rope + undo ≤1000
  steps, `display.rs` DisplayMap, `highlight.rs` off-engine-thread jobs, `search.rs` regex-cursor on rope).
- Platform dependency: none specific — it is a Rust NSH component; backends supply text measurement
  and the native input sink. Measure function is injected (`editor/bench.rs:83-84` uses a fake
  8px/char measure in benches **[verified]**), which is exactly how scode must (and must not) bench (§1.3).
- **[judgment]** scode's PRD bet ("wrap, don't fork", ADR-0001) is supported by the code's size and
  test coverage, but the cost is inheriting its gaps wholesale (whole-value `onChange`, no delta event —
  already tracked as G1 in `docs/prd/040-editor-substrate.md:44`). No ecosystem repo removes those gaps;
  `gpui-kit`'s original Editor (§4) is the upstream of this port, not an alternative surface.

### 1.3 How the Editor is tested and benchmarked

| Layer | Evidence | Covers |
|---|---|---|
| Headless component tests | `crates/nsh-base/tests/base/editor.rs` (2,468 lines), `editor_completion.rs` (1,139), `editor_definition.rs`, `editor_diagnostics.rs`, `editor_languages.rs` **[verified by wc]**; test target requires `editor,plot,rich-editor` (`Cargo.toml` `[[test]] base`) | Typing, carets, completion sessions, diagnostics, languages — driven via `nsh-engine`/`nsh-testing` without QuickJS (`Cargo.toml` dev-deps comment) |
| In-crate benches (ignored) | `editor/bench.rs:1-6` **[verified]**: `bench_highlight_200k`, `bench_wrap_200k`, `bench_diff_wrap_200k`; corpus = repo's own Rust/TSX repeated to 200,000 lines (`:30,39-75`), view = 60 lines (`:35`) | Highlight-job cost (view-first, then lookahead), soft-wrap cost, resident memory via `/proc/self/statm` (`:142-148`) |
| Component bench screens | `examples/bench/README.md` **[verified]**: `GridTs` (200 buttons), `RowsTs` (1,000 recycled rows), `StaticTs`, `Inputs` (10k-item Select), `data-table` (100k×20, `onVisibleRowsChange`), `RichEditor*`, `jank/` (startup + frame gaps vs budgets in `docs/dev/performance.md`), `falling-notes`, `push-sidebar` | JS-vs-Rust component cost via `nsh test … --trace`; engine bench `bench_components` |
| Perf log | `docs/dev/performance.md` **[verified]**: dated A/B entries with method ("three alternating rounds of saved baseline and optimized binaries, min–max ms", e.g. lines 92, 122, 237) and invariants (mount-item counts unchanged) | The real regression record; e.g. gutter-after-edit 7.34–7.48 ms → 15.36–15.46 µs (`:126`) **[measured-in-repo]** |

**[judgment]** For scode, `editor/bench.rs` + `examples/bench/jank` are the correct starting
harness (they measure this Editor), whereas `nsh-perf-bench` measures a finance UI (§2).
scode must add: real-font measurement (bench.rs fakes it), keystroke→paint latency, and
controlled-echo cost at 1/10 MB (PRD S4 in `docs/prd/080-ui-nsh.md:130` already names this).

---

## 2. `nsh-perf-bench`: scenarios, metrics, methodology, reuse?

Read completely: `README.md` (236 lines), `core/src/lib.rs` (1,186), `rust-app/src/main.rs` (513),
`nsh-app/src/{main,native_host,rustui}.rs`, `nsh-app/app/App.tsx` (682), `scripts/{setup,run}.sh`,
`report.py`, `diag_report.py`, `presentmon_join.py`, 3 patches, `docs/{PERFORMANCE-ANALYSIS,PERFORMANCE-ISSUES,PUBLISHING}.md`.

### 2.1 What it is

Same interface/data, four implementations, one renderer family (README:3, **[verified]**):
`nsh-tsx` (pure TSX/QuickJS), `nsh-hybrid` (TSX + Rust module), `nsh-rust` (NSH Rust, no QuickJS),
`rust-gpui` (direct gpui-kit, no NSH) — README:30-35 **[verified]**. NSH variants default to the
**native** backend per OS; `BENCH_BACKEND=gpui` swaps in `nsh-platform-gpui` (README:28).

### 2.2 Scenarios (all 3 s warmup + 3–5 s cooldown, excluded)

| Scenario | Phases (duration) | Stresses |
|---|---|---|
| A `quotes` (README:43-54) | `idle`, `r200`, `r1000`, `r5000`, `r5000_scroll`, `r20000` (10 s each) | 500-row virtual table, 200–20,000 msg/s push, scroll-under-load |
| B `animation` (README:56-65) | `anim_js_{200,1000}`, `anim_native_{200,1000}` (10 s) | Per-frame JS-driven vs native animated values; gpui-kit has no native equivalent (same impl as JS) |
| C `interaction` (README:67-74) | `select_row`, `switch_tab`, `filter_50k`, `select_under_load` (10 s) | Trigger→screen latency; 150-row non-virtual mount/unmount; 50k filter |
| D `compute` (README:76-81) | `compute_100k` (15 s: sort/agg/EMA/5 MB JSON), `compute_under_load` (10 s) | p50/p95 per task; TS vs Rust generators differ numerically (README:37, **[verified] caveat]**) |

Schedule is data, not prose: `core/src/lib.rs:231 schedule()` / `:240 full_schedule()`, with
`BENCH_PHASES=` filtering for diagnostics (`:233-235`) **[verified]**.

### 2.3 Metrics and definitions (README:83-100, `core/src/lib.rs:524 Metrics`) **[verified]**

Startup→first-present (profiler), fps (presents/s — explicitly *not* comparable across
implementations in quotes, README:125), CPU % (single-core = 100%, `getrusage`), memory
(`phys_footprint` macOS; Linux memory **unavailable**, README:18), draw p50/p99
(`draw_start→draw_end`; **not cross-comparable** because NSH computes off the draw thread),
frame-work p50/p99, push/trigger→screen (applied→draw correlation, approx. across NSH threads,
README:100), over-budget frames, compute p50/p95 (`performance.now()` vs `Instant`).
Raw JSON per run under `results/<time>/run<N>/<impl>-<scenario>.json` (README:102).

### 2.4 Published baselines — treat as **[measured-in-repo]**, with version traps

- Linux single run (README:138-157): i7-13700KF/RTX 3060 Ti, 144 Hz, 1600×1000 window.
  At 20k msg/s CPU: TSX 77.9%, hybrid 78.1%, NSH-Rust 73.1%, pure GPUI 25.1%; tab-switch
  latency 22.4 ms vs 2.2 ms. Conclusions (README:159-165): GPUI-Fast-direct wins render-heavy
  scenes ~3× CPU; native GTK backend costs more than GPUI backend (Pango re-measurement);
  language only affects the JS slice (Rust compute 15–20× faster than JS, cross-call ~µs).
- Windows 3-run medians (README:208-230): similar ordering; NSH animation collapses to
  1–2 fps pre-fix (unbounded Direct2D layers, PR #408) — a backend bug, since fixed upstream
  per the repo's own note **[claim→fixed, unverified here]**.
- **Version trap (load-bearing):** perf-bench pins NSH `d3655d3` + 3 local patches
  (`scripts/setup.sh:4-20`, **[verified]**) and gpui-fast 0.1.9 (NSH) vs 0.1.10 (direct GPUI);
  `docs/PERFORMANCE-ISSUES.md:5-9` warns single-round, no stack sampling, hypotheses ≠ root cause.
- **License trap (load-bearing):** no LICENSE file and no `license=` in any Cargo.toml;
  README:236 + `docs/PUBLISHING.md:15` state this explicitly: cannot be borrowed as code,
  only as methodology. `PUBLISHING.md:26-28` also prescribes its own reuse rules
  (fixed commits, ≥3 interleaved runs, full durations, same machine/conditions).

### 2.5 Can scode reuse it directly? — No; reuse three things **[judgment]**

1. **Methodology/names**: phase schedule with warmup/cooldown, `Metrics` fields
   (first-present, applied-queue, commit probe), `report.py` median tables, env/metadata
   capture (`run.sh` writes `metadata.json` with SHA-256 of binaries+patches **[verified]**).
2. **Diagnostic patch idea**: `patches/nsh-002` adds `nsh_core::diag` counters/spans and a
   commit-version probe inside NSH — scode should request/adopt an upstream, opt-in diag
   surface rather than carry patches (cf. PRD 100 §5 "no benchmark-only paths").
3. **The A/B discipline** from `docs/dev/performance.md` (alternating binaries, min–max,
   invariant mount counts) — stricter and more editor-relevant than perf-bench's medians.

Not reusable: the finance app itself, `gpui-kit =0.8.0` pins (`rust-app/Cargo.toml`),
the old NSH rev, or its numbers as scode baselines. Runtime cost is also real:
full run ≈50 min + visible unlocked desktop (README:15,24); `BENCH_QUICK=1` ≈5 min smoke only.

---

## 3. `nsh-compat`: what is frozen, how tested, what scode must pin

- **Frozen today: nothing.** `README.md:22` **[verified]**; contract page
  `references/nsh/docs/dev/compatibility.md:8-10`: holds "from the first release recorded
  in `nsh-compat`"; 0.3.0–0.8.0 made no promises. (HEAD here is 0.9.0, also unrecorded.)
- **Contract when it starts** (`compatibility.md:14-24,37-83` **[verified]**): module exports,
  `nsh:rt` functions, globals, host props/events/style keys, Tailwind, behavior/defaults,
  error classes/codes, `.nsh/types`, `.nshpkg` format. Rules: nothing removed/renamed;
  renames keep aliases forever; types only widen; behavior kept (fixes behind opt-in);
  `nsh:rt` append-only; formats read forever; sole exception = security closures in `closed.txt`.
- **Enforcement** (`nsh-compat/README.md:12-20,40-52` **[verified]**): separate repo with
  `releases/v<ver>/{runtime.txt,types/,tailwind.txt,apps/}` written once, never changed;
  checks are `checkout_apps_run`, `nothing_released_is_removed`, `released_apps_run`
  (`src/` ≈9,200 lines; `apps.rs` 3,955, `compare.rs` 1,018, `values.rs` 1,724).
  It depends on the NSH checkout at `../nsh` via public APIs only (`Cargo.toml:17-20`:
  nsh-core `declarations,shader`, nsh-js, nsh-base `emoji-picker`, nsh-engine) and probes
  for optional fields in `build.rs:25-33` so it compiles against older checkouts.
  Run via `cargo xtask compat` from an NSH checkout (README:29-30).
- License: Apache-2.0 declared (`Cargo.toml:7`) but **no LICENSE file in the checkout**
  **[verified]** — same caveat pattern as perf-bench; treat as reference, not vendoring source.

**Pinning rules for scode [judgment]:** (1) pin NSH `=0.9.0` in `Cargo.toml`/`nsh.lock` and
record the exact `nsh` CLI version (starter makes the same demand: CLI must match crates,
`references/starter/README.md:41-44` **[verified]**); (2) never use APIs newer than the pin
without an ADR bump; (3) run `cargo xtask compat` in CI once a first release is recorded,
and until then run NSH's own `tests/compat` apps as smoke tests; (4) keep scode's own
nshm surface (Editor event wiring, `scode-native`) behind a thin adapter so an NSH bump
touches one crate. Note one documented pre-0.9.0 behavior break already on record
(`compatibility.md:85-92`, Carousel indices) — proof that "0.9.x" needs the pin, not trust.

---

## 4. `gpui-fast` vs `gpui-kit`: a Rust UI layer inside/alongside NSH?

| | `gpui-fast` (Longbridge fork of Zed GPUI) | `gpui-kit` (components on GPUI) |
|---|---|---|
| License **[verified]** | Apache-2.0, © Zed 2022-2025 + Longbridge 2026 (`LICENSE:1-3`) | Apache-2.0 code (`LICENSE-APACHE`); docs also CC-BY-4.0 (`LICENSE-DOCS.md:1-3`) |
| Version **[verified]** | Published 0.1.x line (kit pins `0.1.23`, `gpui-kit/Cargo.toml:72-74`); workspace `upstream_version = "0.3.0"` (`release.toml:4`) = official GPUI it tracks | Crates at `1.0.0` (`gpui-kit/Cargo.toml:52-58`: kit/component/base/macros/assets/fps/webview) |
| Maturity **[claim]** | Fork of Zed GPUI at `UPSTREAM: upstream_commit b0c463b…`; sync discipline in `docs/upstream-sync.md` (logic in `src/fast/`, hooks in upstream files) | "Used to build Longbridge Pro from day one" (`README.md:37,110-112`); 75+ components (`:16,36`) |
| Design **[verified]** | *Retained frame work over immediate GPUI*, not a retained tree: `docs/architecture.md:11,18,37` — reuse/rebuild per view by recorded dependencies (`docs/retained-mode.md:20-24`); scroll layers composite cached tiles (`docs/scroll-layers.md`) | Three layers (`README.md:22-30,61-65`): `gpui-base` behavior ← `gpui-component` styled ← app; `gpui-kit` re-exports one pinned GPUI |
| Perf evidence | **[measured-in-repo]** story-scroll: mean CPU 13.8%→8.7% (−37%), 75/76 stories faster (`docs/story-scroll-cpu.md:26-27`); method: synthetic wheel 15 s, `/proc` CPU, named commits/hardware | Claims "120 FPS", "200K lines" editor (`README.md:42-46`) **[claim]** — no method in README; perf-bench §2.4 is the only comparative measurement found |
| Editor | Renderer only; no editor | `gpui-base/src/input/editor/` exists; NSH Editor is its port (`editor/mod.rs:1`, `docs/dev/editor.md:5`) — so kit's editor advantage is already inside NSH |

**Integration reality [verified]:** NSH already ships the integration scode would want:
`crates/gpui/nsh-platform-gpui` ("embeddable in GPUI and GPUI Kit apps", its `Cargo.toml:3`)
on `gpui-fast 0.1.22` (`crates/gpui/Cargo.toml:57-58`), plus `examples/embed-gpui` where a
GPUI Kit host embeds NSH surfaces and one `gpui-fast` version serves both
(`examples/embed-gpui/README.md:3,48-49`). GPUI backend is deliberately excluded from the
main workspace/CI (`crates/gpui/Cargo.toml:1-5`) — build cost is real and opt-in.

**Answer [judgment]:** scode should use **neither as a second UI layer** for the TSX
workbench. Use `gpui-fast` only indirectly, through NSH's GPUI backend spike (ADR-0009
already frames this correctly), and unify on one gpui-fast version when spiking
(0.1.22 NSH vs 0.1.23 kit today — a mismatch to resolve, not inherit). `gpui-kit` becomes
relevant only if scode pivots to a Rust-native host (then: depend on `gpui-kit` with
feature `gpui-fast`, `crates/kit/Cargo.toml:29`, never both engines). Its retained-mode
ideas (dependency-tracked view reuse, scroll tiles) are worth citing in ADR-0009 as the
*reason* the GPUI spike exists — with perf-bench's native-backend caveat that retained
GPUI still lost to direct GPUI on render-heavy scenes (§2.4), i.e. retention ≠ free.

---

## 5. SuperNSH: `skia`, `webgpu`, `starter`, `widgets`

### 5.1 Shared nshm conventions **[verified]**

All four (and longbridge) follow: root `Cargo.toml` package (keywords include `nshm`)
+ `nsh.json` (`{"nsh":">=0.9.0","exports":{...}}`) + Rust `#[native_module("<pkg>/native")]`
(`skia/src/lib.rs:49`, `webgpu/src/lib.rs:21`, `widgets/src/lib.rs:189`) + TSX under `tsx/`.
`webgpu/docs/architecture.md:40-51` documents *why*: `nsh add` reads the manifest at the
repo root, TSX must live inside the crate, and the Rust module needs a distinct specifier.
scode's own `ext/scode-native` should copy this layout exactly (already implied by PRD 030).

### 5.2 `skia` — reference/defer; do not build the editor on it

- React-Native-Skia API over vendored `skia-safe 0.158.1` (`Cargo.toml:51,60` **[verified]**);
  no reconciler — signal mutates one Rust node, Rust records the frame (`README.md:5`).
  `<Canvas>/<Circle>/<Path>/…` + imperative `Skia.*` (`README.md:55-57,82-88`).
- **[claim]** Parity vs react-native-skia: 46/48 scenes ≤2/255 channel error (`README.md:20`),
  text excluded (`:22`). Platforms: macOS/Linux checked; Windows/Android/iOS CI-only; **no web** (`:11-18`).
- **Build cost [verified]:** prebuilt Skia 18 MB (macOS) / 26 MB (Linux), +17–20 MB per app
  (`README.md:51`); Linux needs GL/EGL/Wayland/X11/fontconfig/freetype + glibc ≥2.35.
  Vendor fork exists because `links="skia"` allows one copy only (`docs/architecture.md:23`) —
  adopting it forecloses stock rust-skia/wgpu features (`:23` ibid.).
- Editor fit: **negative for v1.** NSH Editor draws its own rows; Skia Paragraph is not
  exposed (ADR-0001 already notes this). Candidate later use: minimap/overview-ruler
  rendering or image thumbnails — but NSH's built-in Canvas (HTML-2D subset, `docs/dev/canvas.md:3-5`)
  and overview-ruler parts already cover the first cut. **[judgment] reference only.**

### 5.3 `webgpu` — reference/defer; behind `nsh-gpu`

- Full `navigator.gpu`/`GPU*` spec surface on wgpu (`README.md:5` **[verified]**);
  unsupported Dawn-only exports throw `ERR_WEBGPU_UNSUPPORTED` by design.
- Version skew flagged: README/architecture say wgpu 29 (`README.md:3`, `architecture.md:4`)
  while `Cargo.toml:32` pins wgpu 30 and `architecture.md:13` says 30 — **[verified] inconsistency**;
  pin the manifest if ever adopted. Evidence is screenshot/CI-based per platform
  (`README.md:13-25`), incl. software renderers (lavapipe/WARP); hardware Win/Linux/Android unverified.
- Editor fit: none for text. Only plausible scode use is a GPU minimap/diff-heatmap spike,
  and NSH's own `nsh-gpu` (`GpuRenderer` trait, `crates/nsh-gpu/src/lib.rs:61-105` **[verified]**)
  is the smaller, in-tree path to the same capability. **[judgment] avoid for MVP; spike only post-M1.**

### 5.4 `starter` — reference (pattern mine), do not depend

- A Rust-first production app template (1.1.0, MIT): one crate root is the UI, a TSX package
  (`packages/remote-screen`) proves the signed-package path (`README.md:3-5` **[verified]**).
  Pins NSH 0.9.0 in Cargo and demands matching CLI (`README.md:39-44`); `just check/test/smoke`
  gates (`justfile:5-22`).
- Directly relevant patterns: `src/showcase/infinite_canvas/minimap.rs` — density grid
  (`Density::of :21`), `Projection` project/unproject (`:45-66`), `minimap()` (`:120`)
  over a `Painter` canvas (`draw.rs:58,118,206`); gallery `Editor` wiring
  (`showcase/gallery/view/code_editor.rs:1,39-42`); shell services (capabilities, config
  migrations, error surface) catalogued in `README.md:34`. Editor-*adjacent* only:
  its `image_editor` is a drawing app, not a text editor **[verified]**.
- **[judgment]** Mine `starter` for: app-shell structure, capability-gated services,
  minimap/canvas-overdraw techniques, and i18n wiring (§7). Do not inherit its scope:
  ~30 showcase pages, oauth/speech/bluetooth/etc. deps (`Cargo.toml` head) violate
  scode's "no feature without a PRD line" rule.

### 5.5 `widgets` — avoid (out of scope)

Home-screen widgets: one Widget-Tree IR rendered to WidgetKit/RemoteViews/Plasma/GNOME/
GTK (`README.md:3-14` **[verified]**), built by a separate `nsh-widgets` CLI.
No editor/IDE surface; serveral polish items in the brief (editor view/minimap/overlay)
do not exist here. Only transferable idea: a declarative, data-driven tree IR — which NSH
TSX already is. **[judgment] avoid for scode entirely; revisit only for a future
"now-playing / CI status" desktop widget, post-v1.**

---

## 6. `nsh-longbridge`: production component patterns — borrow, maybe depend

- What it is: styled layer over `nsh/base` behavior, one Rust implementation serving TSX
  and Rust (`README.md:3-4`, `src/lib.rs:1-15` **[verified]**); Apache-2.0, version `0.1.0`,
  `publish = false` (`Cargo.toml:2-8`) — install via `nsh add github:longbridge/nsh-longbridge`
  or a Git dependency (`README.md:10-21`), requiring NSH 0.9 (`README.md:23`).
- Inventory **[verified]**: ~50 components (`src/components/*.rs`: button, dialog, menu,
  context_menu, dropdown_menu, tabs, tree, data_table, table, command, resizable, scroll_area,
  popover, tooltip, toast, …), tokens in three tiers (`README.md:73-77`), themes in `themes/`,
  per-component specs in `docs/components/`, tests per component in `tests/`.
- **Gaps that matter for an IDE:** no `Dock`, no `StatusBar`, **no `Editor`** in its component
  list **[verified by directory listing]** — those live in `nsh-base` (`dock/mod.rs:1-5`
  "no look of its own"; `DockArea` re-export `lib.rs:185,587`; `status_line.rs` module
  `lib.rs:72`). Its `Tree` wraps nsh/base's Tree (`src/components/tree.rs:1-16`), and
  `Resizable`/`ScrollArea`/`Command` are the closest chrome pieces an IDE shell needs.
- Production patterns worth adopting regardless of dependency **[verified]**:
  one component per file with `tokens!` declarations and a no-color-literals test
  (`docs/conventions.md:23-26,62-63`); `Size` foundation driving height/type/icon together
  (`:31-33`); context-instead-of-ancestors for nested parts (`:48-50`); spec-before-code
  review rule (`:41-42`); token tiers seed→semantic→component with derived states
  (`README.md:73-77`); agent-facing docs/MCP (`README.md:39-64`, `mcp/server.mjs`).
- Pinning hazard **[verified]**: repo currently carries a `[patch]` against unreleased NSH
  (token names `font-weight-*`/`min()`/`clamp()` refused by 0.9.0, `Cargo.toml` comment block);
  longbridge also explains why its NSH dep must be caret `0.9`, not `=0.9.0` (two `nsh-core`
  versions cannot coexist in one app build) — scode must pin by **commit**, not version.

**[judgment]** Borrow the conventions now (they are cheap and MIT-free to imitate under
Apache-2.0 either way). Depend later, only after: (a) pinning a commit, (b) proving styled
`Tree/DataTable/Command/menus` coexist with a stock-styled `Editor` in one theme, and
(c) accepting that Dock/Status/Editor styling remains scode's own work on `nsh-base`.

---

## 7. `rust-i18n`: use it — with a reactive wrapper scode must write

- API **[verified]**: compile-time codegen from YAML/JSON/TOML into the binary;
  `i18n!("locales", fallback="en")` + global `t!` macro (`README.md:7,15,38-60`);
  `_version: 1` (file per locale) or `_version: 2` (one file, all locales) (`README.md:100-101`);
  fallback chains + territory fallback (`zh-CN`→`zh`) (`README.md:20-21`); format args
  `%{name}` and `std::fmt` syntax (`README.md:23`); `set_locale()`/`locale()` globals
  (`src/lib.rs:77,86`); optional `load-path` runtime loading via `try_load_locales`
  (`src/lib.rs:14-15`, `README.md:25`); custom `Backend` trait for remote/dynamic catalogs
  (`README.md` "Extend Backend" section); crate extension via `extend!` (since 4.2.0).
  Version 4.2.4, MIT (`Cargo.toml` **[verified]**), Longbridge-authored.
- NSH integration **[verified]**: `nsh-i18n` (feature `build`) reads an app's `locales/`
  with `rust_i18n_support::try_load_locales` (`crates/nsh-i18n/src/lib.rs:12-15,116-124`)
  and bundles translations + Intl language data for TSX apps; `LOCALES_DIR = "locales"` (`:39`).
  Rust apps use the crate directly: starter does `rust-i18n = "4"` + `i18n!("i18n", fallback="en")`
  (`src/lib.rs:7`) over an `i18n/` dir of `_version: 1` YAML pairs **[verified]**.
- Limitations **[verified/judgment]**: (1) default load is compile-time — new languages
  need a rebuild unless `load-path`/custom Backend is used; (2) no ICU plural/select/gender
  machinery found in README/lib surface — plural rules must be hand-rolled per key;
  (3) `cargo i18n` extractor is experimental, YAML/`_version: 2` only (`README.md:354,422`);
  (4) global mutable locale is **not reactive** — starter's workaround leaks strings into
  `'static` caches (`starter/src/store/locale.rs:44-83` **[verified]**): a smell scode
  must not copy; instead drive `set_locale` from scode's own locale signal/store and
  re-render on change (starter's `text()` helper at `locale.rs:37-42` shows the shape).

**[judgment] Depend** on `rust-i18n = "4"` for Rust cores/UI strings; for TSX strings use
NSH's `locales/` bundling and share *one* source set (pick `_version: 1`, file-per-locale,
as starter does — it diffs better than `_version: 2`). Add plural handling as a scode
convention (suffixed keys) until/unless ICU support appears upstream.

---

## 8. Per-repo verdicts

Last activity = HEAD date of shallow clone **[verified]**; version = checkout manifest.

| Repo | License | Version (manifest) | HEAD | Verdict |
|---|---|---|---|---|
| `nsh` | Apache-2.0 | 0.9.0 (`Cargo.toml:19`) | 2026-12-14 `d972f1e` | **Depend** — pinned `=0.9.0`, CLI matched (§3) |
| `nsh-compat` | Apache-2.0 declared, no LICENSE file | 0.1.0, `publish=false` | 2026-12-11 `678d1a0` | **Reference** — run its checks; vendor nothing |
| `nsh-perf-bench` | **None** (README:236) | workspace, old pins (§2.4) | 2026-10-23 `d3359cc` | **Reference methodology only** — code reuse blocked by license |
| `nsh-longbridge` | Apache-2.0 | 0.1.0, `publish=false` (git dep) | 2026-12-14 `9625630` | **Reference now; depend later** at pinned commit (§6) |
| `gpui-kit` | Apache-2.0 (+ CC-BY docs) | crates 1.0.0 | 2026-12-14 `8a76aa0` | **Reference** — spike host only via NSH GPUI backend (§4) |
| `gpui-fast` | Apache-2.0 | published 0.1.23 (kit pin); tracks GPUI 0.3.0 | 2026-12-14 `c606fa6` | **Depend indirectly** via `nsh-platform-gpui` (0.1.22) — unify before spike |
| `rust-i18n` | MIT | 4.2.4 | 2026-09-29 `5f3ea5b` | **Depend** (`"4"`) + write reactive locale wrapper (§7) |
| `skia` (SuperNSH) | MIT | Cargo 0.2.0 (README says 0.1.1 — skew) | 2026-12-12 `54a1f0c` | **Reference** — defer; forecloses stock skia, +17–20 MB (§5.2) |
| `webgpu` (SuperNSH) | MIT | Cargo 0.2.0 (README 0.1.0; wgpu 29-vs-30 skew) | 2026-12-12 `568900e` | **Avoid for MVP** — `nsh-gpu` first (§5.3) |
| `starter` (SuperNSH) | MIT | app 1.1.0 | 2026-12-11 `52a3118` | **Reference** — pattern mine; do not inherit scope (§5.4) |
| `widgets` (SuperNSH) | MIT | 0.5.1 | 2026-12-10 `5c1d574` | **Avoid** — home-screen widgets, no IDE surface (§5.5) |

---

## 9. Concrete PRD/ADR changes (exact docs, exact edits)

No docs were modified by this audit; the following are ready-to-apply edits. **[judgment]**

1. **`docs/prd/040-editor-substrate.md`** — add an "Ecosystem evidence" subsection citing:
   Editor module map (`docs/dev/editor.md:11-42`), 200k ignored benches (`editor/bench.rs:1-6`),
   and the fake-measure caveat (`bench.rs:83-84`). Change S4 acceptance to require a
   real-font variant of `bench_highlight_200k`/`bench_wrap_200k` before any large-mode claim.
2. **`docs/prd/030-architecture.md`** — in the crate graph, add rows: `rust-i18n = "4"`
   (UI strings, compile-time) and `nsh-i18n` `locales/` for TSX, sharing one `_version: 1`
   source set; add invariant "locale is a scode-owned reactive signal; `rust_i18n::set_locale`
   is called only from the locale store" (forbids starter's leak-cache pattern, §7).
3. **`docs/prd/080-ui-nsh.md`** — (a) state Dock/StatusBar/Editor styling come from
   `nsh-base` (longbridge has none, §6); (b) record the longbridge decision:
   "adopt conventions now (`tokens!`, no color literals, `Size` foundation); depend on a
   pinned commit only after the Editor-coexistence spike"; (c) add spike S7: styled
   `Tree`+`Command`+menus from longbridge beside a stock `Editor`, pass = one theme file
   drives both, no color literals in `src/`.
4. **`docs/prd/100-performance.md`** — replace any implied perf-bench reuse with:
   primary harness = NSH in-tree benches + `examples/bench/jank` budgets; methodology
   borrowed from `nsh-perf-bench` (phase schedule, `Metrics` fields, metadata/SHA capture,
   ≥3 interleaved full runs) with explicit note "perf-bench has no license — methodology
   only, no code copied" (§2.4–2.5). Ban quoting its finance numbers as scode baselines.
5. **`docs/prd/120-testing-and-tla.md`** — add rows: (a) run NSH `tests/compat` apps as an
   upstream smoke gate per NSH bump; (b) adopt `cargo xtask compat` checks once
   `nsh-compat` records its first release (§3); (c) perf-nightly must include the
   real-fontEditor benches from item 1 above.
6. **`docs/adr/0001-editor-substrate.md`** — append consequence: "Editor upstream is
   gpui-kit's Editor port; gpui-kit is therefore reference, not an alternative surface.
   Skia Paragraph remains unexposed; `nsh-skia` deferral recorded in ADR-0011 (item 8)."
7. **`docs/adr/0009-desktop-backend.md`** — amend GPUI spike scope: use NSH's
   `nsh-platform-gpui` (gpui-fast) only; pre-condition = single gpui-fast version
   (0.1.22 vs 0.1.23 mismatch today, §4); cite retained-mode design
   (`gpui-fast/docs/architecture.md:18,37`) and perf-bench's native-vs-GPUI backend
   result as the hypothesis under test. Remove any "gpui-kit as UI layer" option.
8. **New `docs/adr/0011-ecosystem-dependencies.md`** — record the §8 table verbatim as the
   dependency policy: depend (nsh pinned, rust-i18n), indirect (gpui-fast), pinned-commit
   candidate (longbridge), reference (compat, perf-bench methodology, gpui-kit, skia,
   starter), avoid (webgpu MVP, widgets). Include the pinning rules from §3.
9. **New ADR or 080 appendix, "SuperNSH deferrals"** — minimap/canvas: first cut uses
   NSH Canvas + Editor overview-ruler; `starter` minimap math (`Density`/`Projection`)
   is the pattern reference; `nsh-skia`/`nsh-webgpu` require a post-M1 spike ADR with
   size budget (skia +17–20 MB **[claim]**) and platform matrix before adoption.
10. **`docs/README.md` §15 index** — link the new ADR-0011 and this audit
    (`research/nsh-ecosystem-audit.md`) from the research/PRD dependency lists.

### Verification note

Every **[verified]** citation above was read at the stated line in the shallow checkouts
listed in the header on 2026-12-14. **[measured-in-repo]** numbers retain their original
hardware/versions (§2.4, §4) and must be re-measured on scode's pinned NSH before use as
budgets. No files outside this audit were written.

NSH_ECO_DONE