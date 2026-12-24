# W88 — extension-source survey (one agent per reference repo)

| | |
|---|---|
| Status | active |
| Owner | one agent per repo (orchestrator t5g) |
| Last updated | 2026-12-21 |
| Depends on | `references/<repo>` (read-only shallow clone), `research/notes/ROOT-CORE-SUMMARY.md` (what scode already has) |

## Question the owner asked
scode must stay **extremely lean**. For this repo, decide what we can take: **core logic** (Rust) we could adopt as crates, **features** we could ship as **extensions / plug-ins** (image viewer, PDF viewer, archive browsing, git viewer, DB client, preview, cloud drives, agent protocols, …), and **UI ideas** (never stitched into the IDE core; the UI stays separate from the core). Bundle size does **not** matter; **idle memory and CPU do**: an extension must cost ~0 MiB / 0 % until the user opens it, and must release memory when closed.

## Method (static analysis only — the box has 11 GB RAM and no swap)
1. Read `README.md`, `docs/`, every `Cargo.toml`, the `ext/` bridge, the app manifest (`nsh.json`), and the Rust sources. **No builds, no `cargo build/test/run`, no `npm install`.** Allowed: `cargo metadata --no-deps --format-version 1`, `tokei`/`cloc`/`wc` if present, reading lockfiles.
2. For every candidate, fill the table below with **file paths you actually read** (verified) and mark everything else **assumed**. Never invent numbers; quote the repo's own measurements with their path.
3. Memory/CPU: estimate from the dependency graph and the design (in-process crate vs separate process vs WASM; tokio runtime per extension; gtk/webkit/webview; image/pdf/font crates; caches). State the **idle** cost when the feature is not open and the **in-use** cost, the measurement method to prove it later (RSS delta with the panel closed vs open, `perf stat` for CPU on a scripted action), and the fallback if it exceeds the budget (budget: idle ≤ 0 MiB / 0 %; in-use ≤ 150 MiB and ≤ 10 % of one core while idle-open).
4. License: name it from the LICENSE file (verbatim type). No LICENSE file ⇒ code cannot be reused; ideas only.

## Output — exactly one file: `research/notes/ext-survey/<repo>.md`
Header (status, owner, last updated, depends on). Then:
1. **What it is** (3 lines) and **architecture** (UI ↔ bridge ↔ core; processes; how extensions work if the repo has a plug-in system).
2. **Candidates table** — one row per feature/crate: `candidate | what it does | code paths (verified) | kind (CORE-CRATE / EXTENSION-PROCESS / EXTENSION-WASM / UI-IDEA / IDEA-ONLY) | heavy deps | idle MiB / in-use MiB / in-use CPU (assumed or quoted) | effort S/M/L | license | verdict ADOPT / ADAPT / IDEA / SKIP` — one `why:` per verdict.
3. **How to keep scode lean with it**: load trigger (first open / file type / command), lifecycle (process or instance torn down on close; no polling threads; no startup scans), and what must be cut from the upstream design to get there.
4. **Measured numbers in the repo** (quote + path) vs **our estimates** (marked assumed).
5. **Top 5 by value per MiB** — ranked.

## Rules
- Touch nothing but your one note file. No edits under `crates/`, `docs/`, `specs/`, `references/`. No commits, no subagents, no builds.
- Paths relative to `references/<repo>/`. Tables over prose. `TMPDIR=$HOME/cache/tmp`, never `/tmp`.
- Finish with exactly: `hc send t5g 'ext-<repo>: DONE <n_candidates> <top1> <n_ADOPT>/<n_ADAPT>/<n_IDEA>/<n_SKIP>'`

## Addendum — darkline (`references/darkline`, Apache-2.0 OR MIT, **Rune** UI, not NSH)
Two agents, two notes; UI is out of scope entirely (different framework) — cores only.
- `ext-darkline` → `research/notes/ext-survey/darkline.md`: `crates/core` (hayro-based PDF interpretation), `crates/render-gpu`/`ink-gpu`/`ink-webgl` (vello), `crates/ocr` + `models/ocr` (runtime, model files, sizes, CPU vs GPU, memory), `crates/sign` (+ `vendor/p12-keystore`), `crates/scan`, `crates/export`, `crates/ffi` (C ABI surface = the sidecar contract), `crates/pdf3d`, `fuzz/`. Answer: can pages be rendered headless to RGBA in a sidecar without Rune/GPU; memory per page at 100 % / 200 % zoom; text layer + search cost; OCR cost; what a `scode` PDF-viewer extension process takes from here and what it must leave out.
- `ext-darkline-ext` → `research/notes/ext-survey/darkline-plugins.md`: `crates/plugins`, `crates/plugins-wasm`, `crates/plugin-gpu`, `crates/mcp`, `crates/js`, `crates/i18n`, `crates/mobile-view`, `crates/rune-view`, `crates/view-core`, `apps/desktop` (threads/timers at idle, startup scans, caches), `deny.toml`, `tear/`. Answer: the WASM plug-in model (manifest, capabilities, transport, fuel/memory limits, lifecycle) versus the VeloFiles model; MCP surface; what the IDE adopts for `scode-ext`.
Same rules: static analysis only, no builds (`cargo metadata --no-deps` allowed), every figure assumed unless quoted with a path.
Finish with `hc send t5g 'ext-darkline: DONE …'` / `hc send t5g 'ext-darkline-ext: DONE …'`.
