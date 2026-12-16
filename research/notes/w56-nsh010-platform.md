# W56 — w56-nsh010-platform: NSH 0.10 bridge, runtime, perf and toolchain deltas

| | |
|---|---|
| Task | `w56-nsh010-platform` — DONE |
| Baseline → target | `d972f1e` → `v0.10.0` (`138a434c0`, 224 commits); W29 spike toolchain was 0.9.0 (`24aaed6`) |
| Read | brief-listed `docs/dev/*.md` at tag + diffs (unchanged: rust-modules, repository-map, workflow, reactive-components, extensions, dock, data-table; tag has no `CHANGELOG.md`); code at tag + git history; scode W42/w29/ADR-0013/PRD080/020; probes in `research/probes/w56-nsh010-platform/` |
| Method | read-only static audit; no builds/new measurements; no new performance numbers quoted |

## 1. nshm/bridge contract — 0.10 deltas for W42

- JsValue (#5588 `9f93167ba`): `BTreeMap<String,V>` (any V) and `HashMap<String,V,S: BuildHasher+Default>` cross as `Record<string,V>`; `BTreeMap<String,String>` retained; non-object rejected, per-key error path, integer-like JS key order note — `crates/nsh-core/src/element/value.rs:925-984`, `docs/dev/rust-classes.md:214-223`.
- AccessibilityState (#6024 `05a8db32d`): new `JsValue` object (booleans/tristate/current; `to_js` omits false fields) — `value.rs:600-657`; Button prop uses same decoder; W42 Button DTO can accept it.
- JsObject/PropEnum unchanged in 0.10: struct needs named fields (`crates/nsh-macros/src/lib.rs:2039`); enum needs `#[prop(tag=…)]`, unit/named variants only, tuple variant rejected (`:2514`), enum generics rejected (`:2269`); structs allow generics; fields camel/rename/default/skip_none; PropEnum camel/rename/alias with aliases in TS union (`:1031-1073`). Macros deltas only SVG asset parsing (`652e3de3f` #6180) and crate metadata/tui (`bc07fcdc8`, `191c7427f`).
- ModuleCx/Promise rules unchanged: sync fn in JS call; `cx` op: `()` -> void, `Result`/value -> Promise; `async fn` -> Promise; `Later` shape — `docs/dev/rust-classes.md:155-176`, `crates/nsh-core/src/element/module.rs:1-11,101-148,215-221`. No NSH time budget for sync calls; 0.10 only adds a cost table (`docs/dev/performance.md:1835-1856`); W42 S/E/A and ≤1 ms rule remain ours.
- `.d.ts`: #6119 `1579b529a` stops duplicate `export declare const` for omitted exports (`component.rs:1853,2074`); #5588 adds `Record<string,V>` and registers nested named types; every build/check writes `.nsh/types` (`docs/dev/tooling.md:5-27`). No other declaration/wire delta.
- `native_module` (#6155 `bc07fcdc8`): specifier/name rules unchanged; attribute records defining crate via `CARGO_PKG_NAME/VERSION` (`nsh-macros/src/native_module.rs:39-53`), `Registry::defined_by` on `registry()` and split parts (`:137-142,209-237`), hidden `__NSH_NATIVE_MODULE_CRATE`; hidden `SetCrate/defined_by/defining_crate/provides/provided` (`component.rs:1128-1142,1397-1427`). #6300 `191c7427f` adds `tui` to `#[native_components]` (`native_components.rs:17-31`).
- Package requirements/parts (#6155 `bc07fcdc8`): header gains optional non-critical `requires` (nshm crate -> {version, optional}; caret semantics, suffixes ignored) and `parts`; `HostProfile::check` includes `minRuntime`, returns every unmet requirement — `nsh-package/src/host.rs:20-50,60-176,260-327`, header fields `package.rs:250-252`, `docs/dev/signed-packages.md:30-74`. App declares nothing in `nsh.json`: `nsh publish` fills `requires` from static imports of Rust nshm in `nsh.lock` (literal `import()` -> optional; TSX/app crates/NSH nshm never listed; computed import or whole `nsh/base|nsh-extra` warns and adds nothing) and `parts` from named imports of `nsh/base` parts / `extra-*`; prints needs line — `crates/nsh-cli/src/requires.rs:1-35`, `signed-packages.md:37-50`. Only nshm of `nsh.lock` covered (Cargo.toml-only link not listed, `:43-44`). Engine checks bundle requirements before running against `host_profile(&sets)` (`nsh-engine/src/host_profile.rs:19-58`, `signed-packages.md:60-74`); `Contents` non_exhaustive; `verify_package/load_package/updates::*` now take `&HostProfile` (breaking Rust host API; JS APIs unchanged) — `signed-packages.md:75-120`.

## 2. Runtime/JS deltas

| Change (hash/PR) | Effect at v0.10.0 | Cite |
|---|---|---|
| quickjs-jit 0.15.0 `3a0365e93` #6298 | QuickJS-NG 0.18; bytecode version `quickjs-ng-0.18.0+d7215b0/bc29/le` (bc28 rejected); chunk loader passes import attributes undefined; OOM/internal errors uncatchable from JS; stable Array.sort; PR-reported faster plain JS calls/first frames | `Cargo.toml:277-282`, `crates/nsh-js/src/bytecode.rs:17-23`, `chunks.rs:172` |
| Reactive `143d97fe5` #6257, `b93c58461` #6307 | Every JS and Rust event handler runs in one batch (effects after handler; reads see writes; ref API flushes first); batches with ≥4 queued runs end through JS trampoline; `linkedSignal`, `async computed` -> resource, `<Loading>`/`loading()`; effect may return cleanup; tracked-write warning | `nsh-core/src/core/components.rs:7592-7628`, `nsh-core/src/reactive.rs:1854-1890`, `nsh-js/src/reactive.rs:1694-1735`, `nsh-core/src/element/flow.rs:260`, `element/reactive.rs:1068-1110`, `element/resource.rs:172-184`, `website/docs/reactivity.md:146-166,285-300,544-555,560-575` |
| `Core::component_event` + JS delivery | Still returns handled bool; wraps dispatch in `handler_batch`, flushes emits; routes to JS unless handled and `!js_listens`; JS payload built only after `dom::handler` lookup; Rust component payload converted only after handler prop exists; scroll-ownership masks are core-only and swallowed if JS did not subscribe; new Drag/AuxClick payload builders | `nsh-core/src/core/components.rs:7592-7628,7670,7871-7965`, `nsh-js/src/host.rs:657-676,685-735,1573-1615,1648-1656`, `nsh-js/src/components.rs:395-422` |
| UTF-16 `02e3774c9` #6246 | TextDecoder UTF-16 end-of-queue: trailing high surrogate + odd byte emits one U+FFFD (WHATWG §14.2.1); fatal errs once; streaming preserved. No change to JsValue string conversion or UTF-16 offsets (ADR-0002 unaffected) | `nsh-js/src/web/encoding.rs:168-208,494` |

## 3. Perf monitoring at v0.10 (counters by name)

- `nsh_core::WorkCounts` (`core/mod.rs:1770-1806`): `ops:1772`, `commits:1774`, `mount_items:1776`, `layouts:1778`, `text_measures:1781`, `layout_cache_hits:1784`, `text_cache_hits:1787`, `style_cache_hits:1789`, `style_cache_misses:1792`, `list_binds:1794`, `text_prepares:1801`, `text_layout_shared:1805`. Last two new in 0.10 from `48d0e803a` #6179 (`docs/dev/performance.md:2288-2317`); all always counted (`tooling.md:611-616`).
- `CommitPhases` unchanged (`nsh-core/src/core/phases.rs:23-52`): `apply, components, flush, layout, cull, lists, text, commands, mount`; total/named `:54-81`, timing on/off `:139-151`. `CommitTiming` (`nsh-engine/src/perf.rs:130-150`): `js, layout, ops, items, phases, work`; `PhaseStats` `:155-207`; `PerfSnapshot.phases/work` `:325-329`; monitor docs `:1-31`; perf.rs unchanged in 0.10.
- `EngineControl::work_counts(done)` (`nsh-engine/src/lib.rs:2535-2542`, message `:2096-2097`, handled `:6255`); Headless `work_counts()` (`nsh-testing/src/headless/mod.rs:1487-1494`). Gap: JS `app.workCounts()` exposes only `ops, commits, mount_items, layouts, text_measures` (`nsh-testing/src/module.rs:1101-1124,3201`), and `trace_work` omits `text_prepares/text_layout_shared` (`nsh-engine/src/lib.rs:6314-6325`); W42 §6.4 must use Rust `Headless::work_counts`/new bridge export or stay on five counters.

## 4. CLI/toolchain and W29 spike → 0.10

- Flag/behavior deltas since `d972f1e`: `nsh run -- <app args>` (#6202 `d35b65590`, `nsh-cli/src/main.rs:379`); `nsh test|run --target ios --device` physical device `--sign/--profile` (#6114 `5cac54be1`, `main.rs:262-267,423,456`); package `--icon` SVG or PNG (#5609 `65e77b4b7`, `main.rs:846`), macOS unsigned without `--sign` (#6154 `479fe9922`, `main.rs:855`); certify/revoke/keygen validations (#6295/#6208/#6209). `check --format json`, `--tsc`, packages `--extension` already at `d972f1e` (`main.rs:310-318,669`).
- Describer/type generation: `nsh check` on Rust apps runs `cargo check --all-targets` per crate first, then incremental `tsc -p … --incremental --tsBuildInfoFile .nsh/tsc.tsbuildinfo` (pinned TS7; `--tsc`/`NSH_TSC` override), writes `.nsh/types` — `nsh-cli/src/check.rs:8-17,95-112,560-570`, `docs/dev/tooling.md:49-77`. Generated workspaces: describe JSON cached at `.nsh/rust/description.json`, format/version checked, CLI uses sets as data (`tooling.md:1117-1123,1138-1149`); `BuiltOnce` now fingerprints external path deps (`03e3b8c8f` #6259), so scode-app edits rebuild hosts.
- W29 spike changes needed: update path deps/CLI from 0.9.0 (`24aaed6`) to `v0.10.0` (`138a434c0`); version must match running CLI or `nsh` refuses (`tooling.md:1149-1160`); regenerate `.nsh/types` via `nsh check` (root tsconfig already extends `.nsh/tsconfig.json`); bytecode cache invalidated by bc29 (fresh build); no spike source change found (sync/async `#[module]`, PropEnum, JsObject used are unchanged). Runner protocol stays `PROTOCOL=5` (`nsh-testing/src/runner.rs:29,196-205`); `nsh test --release -v` flags unchanged; new optional testing APIs: `app.layoutTree` (`nsh-testing/src/module.rs:1725,3078`), `press(…,{button})`, `drag` selector destination, `open(…,{uiScale})`, folder picks/relativePath, input selection headless fixes (`module.rs:474,1256,1266,1316,1025,1164`). W29 RAM/OOM caveat (stock debug runner) not changed by 0.10; use Rust headless or ≥8 GiB free, one build at a time.

## 5. IDE components vs 0.9 / d972f1e (PRD 080/020)

| Component | 0.10 delta / status | PRD 080/020 coverage |
|---|---|---|
| DiffView | New `DiffDecoration` (side + optional path + Editor styling fields), `decorations`, `highlighting` off (#6079 `24c902c32`, fix #6140 `e25b9d9fa`); `diff/mod.rs:239,473,477`, docs `diff.md:193-210` | PRD080 §3.4/§5 custom TextMate/semantic colors in review |
| Terminal | New `readOnly`, `palette` (`TerminalPalette`/`TerminalAnsi` 16 ANSI), `cursorBlink` (#6306 `2b84d4ffb`, `term/mod.rs:49-88`, `term/palette.rs:11-30`); VT fixes #6169/#6217 | PRD080 S5/P2 terminal, read-only output pane, theme tokens |
| Tree | Present at 0.9; no 0.10 changes; controlled expanded/selected, revealItem, renderItem, TreeEvent Action (`tree.rs:437-560`) | Explorer rendering/keyboard; file ops/rename/drag still app |
| Command palette | Present at 0.9; no 0.10 changes; filterable/loading/controlled query, groups, matchedCount, renderItem (`command.rs:419-595`) | PRD020 §4.3, PRD080 §1 palette |
| Dock / Resizable | Dock unchanged in 0.10; Resizable perf/disabled fixes #6095/#6184/#6020; lists gain fading edges, scroll ownership, spare/hidden/kept rows (`scrolling-and-lists.md:22,31,134,177,192,202`) | PRD080 §1/§2 workbench S5; explorer/search lists |
| DataTable | Present at 0.9; unchanged in 0.10 (`data-table.md`; no 0.10 commits) | search/problems tables; no delta |
| Settings UI | No NSH Settings/schema-form component at 0.10; primitives exist (Input/Switch/Select/Slider/NumberInput/Collapsible) | PRD080 §1 `settings/Settings.tsx`, PRD020 §9 remain app-owned |
| Extensions | Extensions unchanged in 0.10; #6155 adds host/nshm/parts checks to extension packages | PRD080 §1 pro/registry, S8 |

## Benefits Supercode

| Feature | What it gives us | ADR/PRD/wave | Confidence |
|---|---|---|---|
| #5588 maps / #6024 AccessibilityState | simpler typed DTO mirrors; map/state props cross directly | W42 task 2, PRD080 §1 | high |
| #6155 requires/host_profile/parts | publish/packaging refuses hosts lacking nshm/parts; static imports recorded | W42 packaging, PRD080 §9, PRD140 | high |
| #6298 quickjs-jit 0.15 | faster JS calls/first frames; forces bytecode rebuild | PRD080 §10, W42 perf | medium (PR-reported, unmeasured here) |
| #6257/#6307 reactive | per-handler batching, linkedSignal/async computed/Loading; fewer manual effect syncs | PRD080 §4, W42 §4 | high mechanism |
| Perf counters v0.10 | Rust WorkCounts adds text_prepares/text_layout_shared; full phases/work in PerfSnapshot/Headless | W42 §6.4 measurement plan | high (JS exposure gap) |
| #6079/#6140 DiffView decorations | app-owned syntax colors + highlighting off; complements Editor decorations | PRD080 §3.4/§5 review | high |
| #6306 Terminal options | read-only output/log pane, theme palette, blink policy | PRD080 S5 P2, PRD020 §2 | high |
| #6189 event indexing + #6179 text layouts | faster component event cleanup and repeated text layouts (upstream bench sections) | PRD080 §10 | medium (no scode bench) |
| #6164/#6100/#5474/#6277/#6153 testing | layoutTree, selection, drag/drop, mouse buttons, uiScale for S7 headless checks | PRD080 S7 | high |

## Risks / breaking

| Risk / change | Impact | Mitigation |
|---|---|---|
| Package Rust API breaks (#6155) | `Contents` non_exhaustive; verify/load/updates take HostProfile; hosts must expose host_profile | update embedders/W42 packaging; builder methods + platform host_profile |
| `#[native_module]` metadata | hidden const + SetCrate; older nsh-core fails; split parts registry | pin all nsh crates 0.10 together; recheck generated workspaces |
| QuickJS 0.18 bytecode bc29 | stale `.nshc`/`.nsh/test/build` rejected; OOM uncatchable; sort stable | rebuild caches; test error paths under limits |
| Handler batching semantics | effects run after handler, exceptions rethrown after effects; ref methods flush; timing changes for writes in handlers | run scode tests + W29 bridge on 0.10; use `batch` outside handlers |
| W29 CLI/crate mismatch | CLI 0.10 rejects 0.9 crates; headless runner RAM OOM risk persists | update path deps/CLI+lock; Rust headless or ≥8 GiB free, one build at a time |
| JS workCounts only 5 | cannot assert text_prepares/layout hits from test JS | extend bridge/test helper or use Rust `Headless::work_counts` |
| `nsh publish` parts/requires blind spots | computed/whole imports or Cargo.toml-only nshm not listed; publish warns | named imports; lock nshm; inspect needs line |
| DiffView decorations narrower than Editor | no gutter/ruler/font/label fields; UTF-16 line ranges per side/file | map scode decorations to DiffDecoration side/path; gutter marks app-side |
| no CHANGELOG.md at tag (`292a3489f`) | release notes unavailable in checkout | use 224-commit git log + PR bodies |

## For the owner

- Adopt v0.10.0 pin for W29/W42 crates+CLI now (path or crates.io 0.10) and re-run W29 check/test at ≥8 GiB; no spike source edits expected.
- Decide W42 §6.4 counter access: expose full Rust WorkCounts through scode-native/test Rust helper vs accept five JS counters.
- If scode ships as nshpkg/embedded, decide whether scode-native is an nshm in nsh.lock (host must link compatible version via requires) or an app `"rust"` set; import nsh/base components by name for parts.
- Keep Settings UI app-owned (PRD080/020); NSH 0.10 has controls only, no schema-form component.
- Adopt `DiffDecoration` for scode diff review and `app.layoutTree`/`drag` selector in S7 smoke tests; keep events batched per frame.
- Treat #6298/#6189/#6179 gains as direction only until measured on scode fixtures.
