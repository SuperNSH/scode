# Track F — Claims and consistency audit

| | |
|---|---|
| Status | Adversarial audit (read-only inputs; this file is the only output) |
| Owner | Track F worker |
| Last updated | 2026-12-14 |
| Depends on | `research/briefs/F-claims-audit.md`, all files under `docs/`, `research/` (A/B/C/fff/synthesis), `specs/tla/`, `benchmarks/README.md` |

Method: every normative budget in `docs/` + `benchmarks/README.md` + `specs/tla/` was extracted
with its `file:line`; research numbers are grouped by source (full vendor catalogue already in
`research/web-research.md:514` appendix rows 1–40). All Markdown links were checked against the
filesystem. TLC was re-run 2026-12-14 (`sh specs/tla/run.sh`, Java 21, tla2tools 2.19): all four
specs pass, exit 0. Synthesis (`research/synthesis.md`) was treated as a prior claim set, not as
evidence: where it is stale against current files that is stated.
Snapshot: citations are to the tree as read at audit start (HEAD). Concurrent EOF appends
landed during the audit (docs/prd/140-release.md, specs/tla/MUTATION.md, appendices in
020/030/060/090/100, one line in docs/README.md:246) and are not audited here.

Verdicts: **SOURCED** = primary source read, dated, method disclosed. **VENDOR** = vendor or
self-published measurement, method partial. **PROPOSED** = scode target with method + gate named
(100 §2), unmeasured. **UNSOURCED** = no cited source and no measurement home. **CONTRADICTED** =
conflicts another location, its own arithmetic, or its cited source.

## 1. Numeric claims and budgets

`benchmarks/README.md:5` says the harness is a plan (not built); `benchmarks/results/` and
`benchmarks/scripts/` do not exist on disk (verified). Therefore every p50/p95 below is a target,
not a measurement, unless marked SOURCED/VENDOR. 100-performance itself says p50s are "expected"
(`docs/prd/100-performance.md:23`).

### 1A. Normative budgets — `docs/prd/100-performance.md` §2 (owner)

| # | Claim (p50 / p95 / hard or p99) | Location | Source cited | Dated? | Method? | Verdict |
|---|---|---|---|---|---|---|
| N1 | Cold → first window 150/250/400 ms | docs/prd/100-performance.md:30 | none (target) | doc 2026-12-14 :8 | §3 defs :80+, harness §4 | PROPOSED |
| N2 | Cold → interactive 200/300/500 ms | docs/prd/100-performance.md:31 | none | same | same | PROPOSED |
| N3 | Warm → interactive 80/150/250 ms | docs/prd/100-performance.md:32 | none | same | same | PROPOSED |
| N4 | Idle RSS no folder 80/120/150 MB | docs/prd/100-performance.md:33 | none | same | RSS §3, dhat/smaps §4 | PROPOSED |
| N5 | RSS 10k-ws, 1 file, LSP 220/320/400 MB | docs/prd/100-performance.md:34 | none | same | same | PROPOSED |
| N6 | Idle CPU 0.0/0.0/0.1% | docs/prd/100-performance.md:35 | none | same | 60 s sample :90 | PROPOSED |
| N7 | Quit 100/200/400 ms | docs/prd/100-performance.md:36 | none | same | hyperfine §4 | PROPOSED |
| N8 | Keystroke→paint 10k lines 6/16/33 ms | docs/prd/100-performance.md:42 | none | same | frame trace §3 | PROPOSED |
| N9 | Keystroke→paint 100k large 10/25/50 ms | docs/prd/100-performance.md:43 | none | same | same | PROPOSED |
| N10 | Selection drag 10k 6/16/33 ms | docs/prd/100-performance.md:44 | none | same | same | PROPOSED |
| N11 | Scroll frame 120 Hz 3/8/16 ms | docs/prd/100-performance.md:45 | none | same | trace | PROPOSED |
| N12 | Multi-caret 1k 10/30/60 ms | docs/prd/100-performance.md:46 | none | same | injected typing | PROPOSED |
| N13 | Undo/redo 10k-line 5/20/50 ms | docs/prd/100-performance.md:47 | none | same | harness | PROPOSED |
| N14 | Find next, 100k matches, 10 MB 10/30/60 ms | docs/prd/100-performance.md:48 | none | same | harness | PROPOSED |
| N15 | Open 10 MB → first screen 60/150/300 ms | docs/prd/100-performance.md:49 | none | same | §3 first-screen | PROPOSED |
| N16 | Open 100 MB read-only 800 ms/1.5 s/3 s | docs/prd/100-performance.md:50 | none | same | same | PROPOSED |
| N17 | Save 1 MB 5/20/50 ms | docs/prd/100-performance.md:51 | none | same | harness | PROPOSED |
| N18 | External reload 10 MB clean 50/150/300 ms | docs/prd/100-performance.md:52 | none | same | harness | PROPOSED |
| N19 | Reparse 1 char, 1k lines 2/8 ms | docs/prd/100-performance.md:58 | none | same | Divan bench | PROPOSED |
| N20 | Highlight slice/frame 1/2 ms | docs/prd/100-performance.md:59 | none | same | trace | CONTRADICTED (see C6) |
| N21 | LSP didChange→ack mock 1/5 ms | docs/prd/100-performance.md:60 | none | same | mock server | PROPOSED |
| N22 | Completion result→rendered 30/80 ms | docs/prd/100-performance.md:61 | none | same | trace | PROPOSED |
| N23 | Hover result→rendered 40/100 ms | docs/prd/100-performance.md:62 | none | same | trace | PROPOSED |
| N24 | Definition result→nav 60/150 ms | docs/prd/100-performance.md:63 | none | same | trace | PROPOSED |
| N25 | Diagnostics 5k → decorations 8/20 ms | docs/prd/100-performance.md:64 | none | same | bench | PROPOSED |
| N26 | Diagnostics render frame 8/16 ms | docs/prd/100-performance.md:65 | none | same | trace | PROPOSED |
| N27 | Ws-search first results 100k 400 ms/1.5 s | docs/prd/100-performance.md:66 | none | same | harness | PROPOSED |
| N28 | Quick-open first results 100k warm 20/50 ms | docs/prd/100-performance.md:67 | none | same | harness | PROPOSED |
| N29 | Structural first results 10k 100/300 ms | docs/prd/100-performance.md:68 | none | same | harness | PROPOSED |
| N30 | Ext host cold start ≤150 ms | docs/prd/100-performance.md:74 | "proposed; S8" | same | S8 (unbuilt) | PROPOSED |
| N31 | Ext RPC ≤2 ms p95 | docs/prd/100-performance.md:75 | "proposed; S8" | same | S8 | PROPOSED |
| N32 | 10 ext/5 active ≤100 ms, ≤64 MB | docs/prd/100-performance.md:76 | none | same | none named | UNSOURCED |
| N33 | Ext loop stop ≤50 ms after deadline | docs/prd/100-performance.md:77 | none | same | none named | UNSOURCED |
| N34 | Crash restart → re-activated ≤1 s | docs/prd/100-performance.md:78 | none | same | none named | UNSOURCED |

### 1B. Numbers outside 100 §2 (docs, benchmarks, ADRs)

| # | Claim | Location | Source cited | Dated? | Method? | Verdict |
|---|---|---|---|---|---|---|
| N35 | RSCode/VSCode/Zed 0.83s/1.9s/199MiB etc.; "budget even lower 0.66/2.89/228" | docs/README.md:27 | RSCode bench URL :27 | 2026 (research B) | disclosed in research B §6.1 | VENDOR, comparative CONTRADICTED (C2) |
| N36 | ≤300 ms cold, ≤150 warm (G1) | docs/README.md:55 | none (target) | doc dated | hyperfine at :100 | PROPOSED (duplicate of N2/N3) |
| N37 | G4: ≤400 MB with 10 MB file + LSP + 50k ws | docs/README.md:58 | none | same | none named | CONTRADICTED fixture vs N5 (C4) |
| N38 | Idle CPU "any nonzero = bug" | docs/README.md:107 | none | same | sampler | CONTRADICTED vs N6 hard 0.1% (C3) |
| N39 | Root entries ≤100 ms (100k folder) | docs/prd/010-product-scope.md:78 | none | same | none | UNSOURCED |
| N40 | Palette ≥100 cmds ≤16 ms @10k entries | docs/prd/010-product-scope.md:79 | none | same | none | UNSOURCED |
| N41 | Quick-open ≤50 ms; cold index 100k ≤2 s | docs/prd/010-product-scope.md:80 | none | same | §100 for 50 ms only | PROPOSED (50) / UNSOURCED (2 s) |
| N42 | Theme live switch <50 ms, ~40 tokens | docs/prd/010-product-scope.md:84 | none | same | none | UNSOURCED |
| N43 | 1k cursors ≤50 ms | docs/prd/010-product-scope.md:96 | none | same | none | CONTRADICTED vs N12 30 ms p95 (C6b) |
| N44 | 10k undo ops ≤100 MB | docs/prd/010-product-scope.md:97 | none | same | none | UNSOURCED |
| N45 | Find highlights ≤16 ms, 10k matches | docs/prd/010-product-scope.md:98 | none | same | none | UNSOURCED (≠ N14 metric) |
| N46 | Binary guard: NUL in first 8 KB | docs/prd/010-product-scope.md:108 | none | same | none | UNSOURCED (threshold unstated source) |
| N47 | Highlight viewport ≤3 ms | docs/prd/010-product-scope.md:115 | none | same | none | CONTRADICTED vs N20/050 (C6) |
| N48 | LSP timeouts init/req 10 s, shutdown 2 s; restart 250ms→4s ×5 | docs/prd/060-lsp.md:75 | none (policy) | same | mock tests §11 | PROPOSED |
| N49 | LSP overhead ≤5 ms; server ≤3 s to diagnostics; client ≤10 MB | docs/prd/060-lsp.md:200 | none | same | trace/mock | PROPOSED (≤5 ms also 100:195) |
| N50 | Grammar size 6 packs ≤12 MB/platform | docs/prd/050-syntax-intel.md:71 | research B core+10 ≈11 MB | research dated | "measured in CI" :72 | SOURCED as prior, target PROPOSED |
| N51 | Index: first rows <100 ms; 100k ≤2 s warm, ≤10 s cold; LMDB cap 512 MB; cap 500k entries | docs/prd/090-workspace-io.md:61 | none | same | harness (unbuilt) | UNSOURCED; caps CONTRADICTED vs research (C5) |
| N52 | Quick-open ≤50 warm / ≤80 cold-while-indexing | docs/prd/090-workspace-io.md:68 | none | same | harness | PROPOSED; ≤80 ms UNSOURCED |
| N53 | Watcher 75 ms debounce; batch ≤1k | docs/prd/090-workspace-io.md:41 | fff family :41 | same | notify | PROPOSED |
| N54 | Visible nodes <1,500 (design budget) | docs/prd/080-ui-nsh.md:159 | none | same | "verify" 100:194 | UNSOURCED (no source; cf N55) |
| N55 | NSH sandbox heap 256 MB, 2 s/call, 200,000 nodes | research/nsh-integration.md:214 | NSH docs/sandbox | undated docs | docs table | SOURCED (docs), not a scode measurement |
| N56 | PR gates: Divan ±5%, iai ±2%, smoke startup ≤500 ms | docs/prd/100-performance.md:145 | none (policy) | same | CI (unbuilt) | PROPOSED; 500 ms CONTRADICTED vs N2 (C3) |
| N57 | ≥30 runs (startup ≥50) per metric | docs/prd/100-performance.md:91 | none (method choice) | same | stated method | PROPOSED (method, not a result) |

### 1C. Research / vendor numbers (not scode measurements)

| # | Claim | Location | Source cited | Dated? | Method? | Verdict |
|---|---|---|---|---|---|---|
| V1 | fff: 10–100× glob, 10× fzf, 20–50× CLI; 500k warm "sub-10 ms" vs rg 3–9 s | research/fff-analysis.md:41 | crate docs/README, FAQ | undated in file | method excluded (startup excluded :43) | VENDOR |
| V2 | fff gate (proposed for scode): quick-open ≤30 ms @100k, RSS ≤80 MB @200k | research/fff-analysis.md:88 | none (scode proposal) | same | to-be-measured | CONTRADICTED vs docs 50 ms (C5) |
| V3 | NSH 20k updates/s: 73–78% core vs GPUI Fast 25% | research/nsh-integration.md:525 | NSH docs comparison | undated | 500-row table | VENDOR |
| V4 | ast-grep TS fork parser +29.74%, traversal +10.16%, outline −22.2% CPU | research/web-research.md:166 | ast-grep blog series 2026 | 2026 | disclosed gates | SOURCED (as reported); scope ≠ editor |
| V5 | Mesquite first-use ≤0.1 ms vs median 19 ms (range 0.1–619) | research/web-research.md:192 | docs.rs v0.2.0 vs DeepWiki | 2026-11-11 | conflicting renders | CONTRADICTED internally (research D3 :572) |
| V6 | Extism bulk copy 64 KiB ≈224 µs, ≈284–298 MiB/s (M2) | research/web-research.md:320 | dylibso blog, Criterion | undated blog | M2, 4-pass copy | SOURCED (as reported); ≠ WIT call cost (:324) |
| V7 | No primary Wasmtime compile/instantiate cold-start ms found | research/web-research.md:324 | gap statement | 2026 pass | — | SOURCED gap → N30/N31 correctly PROPOSED |
| V8 | Zed first frame 258±78 ms new window, 225±18 warm (n=10) | research/web-research.md:414 | zed discussion #51187 | undated | hyperfine, M2 Pro | SOURCED (as reported) |
| V9 | VS Code old line-array: 35 MB/13.7M lines ≈600 MB, 40–60 B/line | research/web-research.md:34 | VS Code blog 2018 | 2018-03-23 | stale absolutes flagged :23 | SOURCED (stale) |
| V10 | Zed crates 211 GPL-3.0 / 20 Apache-2.0; Apache list UNKNOWN | research/reference-mining.md:268 | claimed rg count, list not recorded | checkout date unstated | command given, not pasted | SOURCED count / UNSOURCED list |
| V11 | RSCode budgets: window 0.66 s, ready 2.89 s, peak 228 MiB | research/reference-mining.md:102 | RSCode performance.md budgets table | undated | budget table, not median | SOURCED (as budget, not measurement) |
| V12 | TLA state counts 363 / 932 / 13,701 / 848 "states" | specs/tla/README.md:8 | TLC run claimed :21 | 2026-12-14 :21 | re-run here: generated = 363/932/13701/848 exactly; distinct = 114/283/2461/227 | SOURCED generated-count; label CONTRADICTED (see §4) |

## 2. Cross-document contradictions

| # | Contradiction | Location A | Location B |
|---|---|---|---|
| C1 | Folding in MVP (P0) vs P1 | docs/README.md:85 (Editing P0 incl. folding), :86 (fold data) | docs/prd/010-product-scope.md:103 F-29 = P1 |
| C2 | RSCode budget "even lower" — 2.89 s > 1.9 s, 228 > 199, only window lower | docs/README.md:29 | docs/README.md:30 (same bullet) |
| C3 | Startup/CPU gate tiers unstated: release ≤300 ms p95 vs PR/M1 ≤500 ms (=hard-fail N2); idle CPU "any nonzero=bug" vs hard 0.1% | docs/README.md:100, :107 | docs/prd/100-performance.md:31, :35, :147; docs/prd/130-roadmap.md:37 |
| C4 | RSS-with-workspace: ≤400 MB fixture = 10 MB file+LSP+50k ws vs table fixture = 10k ws, 1 file, LSP (p95 320) | docs/README.md:58 | docs/prd/100-performance.md:34 |
| C5 | Quick-open gate 30 ms (research proposal) vs 50 ms (all docs); index cap 200k vs 500k entries; RSS ≤80 MB @200k has no docs home | research/fff-analysis.md:88, :70 | docs/prd/010-product-scope.md:80; docs/prd/090-workspace-io.md:66; docs/adr/0010-file-index.md:25 |
| C6 | Highlight budget: viewport ≤3 ms vs slice p95 ≤2 ms vs "no call blocks frame >2 ms" vs NSH-supplied slice ≈25 ms native/≈4 ms wasm (cannot choose) | docs/prd/010-product-scope.md:115 | docs/prd/100-performance.md:59; docs/prd/050-syntax-intel.md:96, :179 |
| C6b | Multi-caret: 1k cursors ≤50 ms (F-22) vs typing p95 30 ms (N12) — different verbs, never reconciled | docs/prd/010-product-scope.md:96 | docs/prd/100-performance.md:46 |
| C7 | Large-file LSP: disable LSP >20 MB by default vs full-sync whole text every 150 ms >20 MB / >256 KB | docs/prd/010-product-scope.md:107; docs/prd/040-editor-substrate.md:127 | docs/prd/060-lsp.md:95; docs/prd/030-architecture.md:150; docs/adr/0002-editor-delta-contract.md:20 |
| C8 | Settings precedence puts read-only `.vscode` compat above `.scode` workspace (compat wins) | docs/prd/030-architecture.md:214 (1 defaults … 4 folder compat, "highest wins") | docs/prd/090-workspace-io.md:133; docs/prd/010-product-scope.md:150 (same order) |
| C9 | Undo on tab eviction: keep active+2 MRU, recreate others (cursor/scroll only) vs "undo sacred", F-23 survives save, 50 tabs | docs/prd/080-ui-nsh.md:56 | docs/prd/020-ux-spec.md:22; docs/prd/010-product-scope.md:97, :81 |
| C10 | Workspace trust is P0 and gates LSP spawn, but scheduled M3 while LSP ships M1/M2 | docs/prd/010-product-scope.md:153 F-78 P0; docs/prd/060-lsp.md:208 | docs/prd/130-roadmap.md:58 (M3 scope) |
| C11 | Windows: P1/M5, MVP = macOS+Linux only, but S1 (M1) requires 3-platform parity incl. Windows IME | docs/prd/010-product-scope.md:198, :172 | docs/prd/080-ui-nsh.md:123, :132 |
| C12 | Extension P0 evasions: F-90/92/93 "P0 (spec)", F-91 "P0 flag/P1 default" vs MVP rule "all P0 pass" and WASM-at-M4 | docs/prd/010-product-scope.md:162, :163, :176 | docs/README.md:90; docs/prd/070-extensions.md:14 (E1 at M4) |
| C13 | Crate graph vs tables: mermaid `SYN --> DOC` but syntax table depends only proto+tree-sitter; 030 omits `scode-languages` entirely | docs/prd/030-architecture.md:96 (graph) | docs/prd/030-architecture.md:112 (table); docs/project-structure.md:53, :71 |
| C14 | "only crate that touches disk" = workspace vs index LMDB/watcher + ext `.scx`; unsafe exception differs (audited FFI only vs +scode-ext) | docs/project-structure.md:87, :85 | docs/prd/090-workspace-io.md:63 (LMDB); docs/prd/030-architecture.md:125 |
| C15 | `App.tsx` at `src/App.tsx` vs repo-root `App.tsx` | docs/prd/080-ui-nsh.md:23 | docs/project-structure.md:16 |
| C16 | Ext ABI: "WIT + JSON; host fns `(ptr,len)->i32` shared buffer" vs open question "component vs core wasm — decide at M4" | docs/prd/070-extensions.md:59 | docs/prd/070-extensions.md:189 |
| C17 | SearchCancel listed as a spec row implying existence vs Planned (M2), file absent (verified `ls specs/tla/`) | docs/prd/120-testing-and-tla.md:89 | specs/tla/README.md:12 |
| C18 | Benchmark result schema: two incompatible `schema:1` shapes (metric/fixture/unit/p50..p99 vs scenario/metric=p95_ms/value) | docs/prd/100-performance.md:114 | benchmarks/README.md:54 |
| C19 | Watcher debounce user promise ≤300 ms vs implementation 75 ms (compatible but unlinked; three homes) | docs/prd/010-product-scope.md:61 | docs/prd/090-workspace-io.md:41; docs/prd/030-architecture.md:168 |
| C20 | DB policy residue: "no DB" consequence vs LMDB decision in same ADR; SQLite trigger object is "index" (LMDB) not JSON state | docs/adr/0008-state-storage.md:15, :21 | docs/prd/030-architecture.md:240 (fixed wording); docs/prd/010-product-scope.md:226 |
| C21 | Update policy now aligned off-by-default — residual: D5 demo assumes update check, 080 says updater manifest "hosted" (active-sounding) | docs/prd/110-security.md:91, :127; docs/prd/010-product-scope.md:205 | docs/prd/130-roadmap.md:113 (D5); docs/prd/080-ui-nsh.md:148 |
| C22 | Wireframe shows OUTLINE (P1), Git branch `⌥ main` (P2/excluded), `[⌘K]` in v1 chrome | docs/prd/020-ux-spec.md:29, :38, :41 | docs/prd/010-product-scope.md:138 F-63 P1, :155 F-80 P2 |

Resolved since synthesis (do not re-fix): Windows correctly Deferred in README §6
(`docs/README.md:91`); `BufferEdit` gone from docs (only synthesis/brief mention it);
multi-window correctly P2 in roadmap (`docs/prd/130-roadmap.md:58`); outline correctly
"stays P1, after M2" (`docs/prd/130-roadmap.md:44`); diagnostics 150 ms now
consistent (`docs/prd/010-product-scope.md:117` = `docs/prd/060-lsp.md:113`).

## 3. Terminology drift

- **Editor vs editor**: canonical is NSH's Rust `Editor` (`docs/README.md:254` glossary), but
  prose alternates "the Editor", "editor buffer" (`docs/README.md:147`), "NSH Editor"
  (`docs/prd/040-editor-substrate.md:57`) with no rule for capitalisation. Pick: `Editor` =
  component, "editor" = product surface.
- **nshm vs module**: `nshm` = crate kind (`docs/README.md:253`), yet exports are called
  "typed modules/classes" (`docs/README.md:164`) and "nshm module/class methods"
  (`docs/prd/030-architecture.md:66`). Module (JS-facing) ≠ nshm (crate) is never stated.
- **fff-search vs fff-core**: package is `fff-search`; directory is `crates/fff-core`.
  Docs correctly use `fff-search` (`docs/adr/0010-file-index.md:14`) but cite the handler at
  `crates/fff-core/src/log.rs` (`docs/adr/0010-file-index.md:20`) without noting name≠dir —
  readers will grep for a nonexistent crate. Bare "`fff` index" (`docs/README.md:88`) adds a
  third form. `fff-grep` is used consistently.
- **DocSync vs BufferEdit**: current docs consistently say `DocSync`
  (`docs/prd/010-product-scope.md:176`); `BufferEdit` survives only in
  `research/synthesis.md:65` and this brief. Dead-alias risk only. Related drift: README
  calls it "delta sync" (`docs/README.md:92`), 040 calls the mirror "shadow document"
  (`docs/README.md:256`), 030 "shadow text" — three names, one object.
- **ShadowDoc API drift**: `observe/apply_local/resync/snapshot/delta`
  (`docs/project-structure.md:68`) vs TLA actions `Observe/Drain/Resync/Send`
  (`specs/tla/DocSync.tla:28`) vs 120 traceability `Drain/Resync → apply_local`
  (`specs/tla/README.md:41`). `Drain`↔`apply_local` mapping is asserted, not obvious.
- **Host**: "extension host process" (M4), "`scode-ext-host`", and NSH "host tells grants"
  (`docs/prd/070-extensions.md:172`) — three hosts (ours, NSH's, WASM host) share one word.
- **MB vs MiB, RSS vs footprint**: budgets in MB RSS (`docs/prd/100-performance.md:33`) sit
  beside vendor MiB footprint (`docs/README.md:29`); research B warns "RSS≠footprint, never
  mix" (`research/web-research.md:543`) but the PRD never defines conversion. 100 §3 defines
  RSS only.
- **Folder vs workspace settings**: precedence lists say `workspace < folder (compat)`
  (`docs/prd/090-workspace-io.md:133`) where "folder" means `.vscode` inside the workspace —
  collides with F-75 "folder" (`docs/prd/010-product-scope.md:150`).

## 4. Links, anchors, duplicated facts

Verified by filesystem (`ls`, link-target existence for every `[]( )` in `docs/ research/ specs/
benchmarks/`): **zero broken relative Markdown links in current docs** — all 26 PRD/ADR/README
targets exist, including `research/fff-analysis.md` (synthesis item 9 is now stale). Remaining:

- **Wrong-target link (semantic)**: `docs/README.md:249` describes `research/README.md` as
  "Prior art + web research inputs" index, but `research/README.md:1` is titled
  "# fff — analysis for scode" and is a near-duplicate of `research/fff-analysis.md`
  (diff = 2 lines: SIGSEGV/libgit2 bullet only in fff-analysis, `research/fff-analysis.md:63`).
  File exists; content is the wrong document. This is also the largest one-fact-two-homes
  violation (96 lines duplicated).
- **Missing files referenced as if present**: `benchmarks/scripts/{app,startup,index}.sh`
  (`benchmarks/README.md:80`), `benchmarks/results/` (`docs/prd/100-performance.md:128`),
  `specs/tla/SearchCancel.tla` (C17), `crates/ src/ App.tsx nsh.json` (target layout,
  `docs/project-structure.md:14` — labelled "nothing scaffolded" :4, acceptable there only).
- **Anchor drift**: `docs/prd/100-performance.md:124` method `#3-definitions` (correct GitHub
  slug for "## 3. Definitions" `docs/prd/100-performance.md:80`) vs `benchmarks/README.md:66`
  `#definitions` (no such slug). One of the two JSON examples is unresolvable.
- **TLA state-count label**: `specs/tla/README.md:8` "363 states" is TLC *generated* count;
  distinct states are 114 (DocSync), 283 (SaveWatch), 2461 (LspSync), 227 (ExtRpc) per today's
  re-run. Counts are reproducible; the word "states" mislabels them. `docs/README.md:181`
  "pass TLC at documented bounds" is now verified true.
- **Numbering drift**: `docs/prd/060-lsp.md:228` open questions run 1, 3, 4, 5 (2 deleted,
  unrenumbered). Any external citation to "060 Q2" is dangling.
- **Duplicated facts (one-fact-one-home violations)**: budgets exist in README §4+§7 and
  100 §2 (two homes, drifted at C3/C4); "30 common settings" at
  `docs/prd/010-product-scope.md:66` and `docs/prd/090-workspace-io.md:139` with no list in
  either; quick-open 50 ms in four files (010 F-04, 090 §4, ADR-0010, 100 §2); watcher 75 ms
  in three files (C19); LSP recipes (3 servers) in README §6 and 060 §8.
- **Weak references**: `research/synthesis.md:60` claims `fff-analysis.md` absent — false
  today; synthesis also cites pre-fix line numbers throughout (e.g. its `100:121` anchor item
  vs current `:124`). Synthesis must be read as dated 2026-12-14 pass-1, not current truth.
- `readme.md:13` (repo root, lowercase) links `research/README.md` as "Research" — lands on
  the duplicate fff analysis, not an index (same defect as above).

## 5. Missing acceptance criteria for P0 features

010 §2 rule 2 (`docs/prd/010-product-scope.md:22`): every P0 needs user story + numbered
AC + performance budget + test type. The register gives prose AC for all P0 rows (no empty
cells), but the following P0 IDs lack a **measurable** criterion and/or a named test type —
they cannot pass/fail as written:

- No numeric threshold at all: F-01 (layout shift unmeasured), F-05 ("50 tabs no jank"),
  F-06, F-07, F-20, F-21, F-25, F-26, F-27, F-28, F-34 (threshold given, no test), F-41, F-45,
  F-46, F-47, F-48, F-49, F-70 (fsync "documented" ≠ criterion), F-72, F-73, F-74, F-76,
  F-78, F-79, F-90, F-92, F-93. (IDs per `docs/prd/010-product-scope.md:77`–`:165` register.)
- Numeric but with no test type / harness home: F-02, F-03, F-08, F-22, F-23, F-24, F-32,
  F-40 (viewport 3 ms has no bench row), F-42, F-43, F-44, F-60, F-75, F-77.
- Self-exempting P0: F-90/F-92/F-93 are "P0 (spec)" and F-91 "P0 flag/P1 default"
  (`docs/prd/010-product-scope.md:162`) — §6.1 "all P0 pass" (`:174`) is untestable for them.
- Missing entirely from register-as-P0: workspace trust enforcement test (F-78 has prose but
  no test; the kill-9/backup drill lives only in roadmap M3 exit).

Minimum fix per ID: one measurable sentence + "(test: …)" naming unit/headless/UI/perf/TLA.

## 6. Top 15 fixes (ranked by impact, exact edits)

1. **C10 trust timing (security gate ships after the thing it gates).** In
   `docs/prd/130-roadmap.md:58` move "trust prompts" from M3 scope to M1 scope; add to M1
   exit: "untrusted folder spawns no LSP (test)". Delete from M3 line.
2. **C7 large-file LSP.** In `docs/prd/060-lsp.md:95` replace "document > 20 MB … send whole
   text at most every 150 ms" with "files > 20 MB: LSP off by default (010 F-33); if user
   opts in, full-sync at most every 150 ms and never above 100 MB". Mirror the cap in
   `docs/prd/030-architecture.md:150` and `docs/adr/0002-editor-delta-contract.md:20`.
3. **C9 undo eviction.** In `docs/prd/080-ui-nsh.md:56` replace the active+2 MRU sentence
   with: "Keep every tab's Editor state (buffer+undo) alive for the session; measure idle
   RSS/tab in S4; if RSS/tab > X MB (recorded), revisit with upstream serializable undo."
   No X exists yet — S4 must produce it before M1 exit.
4. **C1 folding P.** In `docs/README.md:85` delete "folding," from the P0 Editing cell and
   add "folding (P1)" to Deferred; in `docs/README.md:86` change "bracket/indent/fold data"
   to "bracket/indent data (fold data P1)". (Or promote F-29 to P0 in 010 — pick one home.)
5. **C8 settings precedence.** In all three files (030:214 list, 090:133, 010 F-75) rewrite
   order as: `defaults < user < .vscode compat (read-only) < .scode workspace < env`, and
   in 030 delete the ambiguous "highest wins" header or list it top-down.
6. **C2 RSCode prose.** In `docs/README.md:30` replace "is even lower (0.66 s window, 2.89 s
   ready, 228 MiB peak)" with "lists budgets (0.66 s window, 2.89 s ready, 228 MiB peak) —
   lower on window only; higher on ready/peak than its measured run".
7. **C3 gate tiers.** Add one sentence to `docs/prd/100-performance.md:147`: "PR/M1 smoke
   startup ≤500 ms is the hard-fail bound (N2); the release gate remains p95 ≤300 ms
   (§2). M1 exit inherits the smoke tier (`130-roadmap:37`)." And align
   `docs/README.md:107` to "idle CPU hard-fail >0.1% (100 §2)".
8. **C4 RSS fixture.** In `docs/README.md:58` replace the G4 parenthetical with the 100-table
   fixture verbatim: "(100 §2: 10k-file ws, 1 file, LSP; p95 320 MB, hard 400 MB)" and add
   the 10 MB/50k case as a separate row in 100 §2 or delete it from G4.
9. **§4 research/README duplicate.** Replace `research/README.md` body with a real index
   (one line per research file + verdict), and point `docs/README.md:249` at it. Keep
   fff facts only in `research/fff-analysis.md`. Also fix `readme.md:13` label if needed.
10. **C5 quick-open/index numbers.** Pick one: change `research/fff-analysis.md:88` and
    `research/README.md:86` gate 30 ms → 50 ms (docs win), and index cap 200k → 500k
    (`research/fff-analysis.md:70`) to match `docs/prd/090-workspace-io.md:66`; or change
    docs. Record the loser as superseded in ADR-0010.
11. **C6 highlight budget.** In `docs/prd/010-product-scope.md:115` change "highlight
    viewport ≤ 3 ms" to "≤ 2 ms p95 (100 §2)"; in `docs/prd/050-syntax-intel.md:179` keep
    2 ms; delete any implication scode sets the slice (050:96 already correct — cite it).
12. **C17+C18 spec/schema honesty.** In `docs/prd/120-testing-and-tla.md:89` append
    "(planned M2; no file yet)" to SearchCancel row (mirror `specs/tla/README.md:12`).
    In `benchmarks/README.md:66` change `#definitions` → `#3-definitions`, and replace
    its JSON example with the 100 §2 shape (or vice-versa) so one schema:1 exists.
13. **C13/C14 crate rules.** In `docs/prd/030-architecture.md:96` delete edge `SYN --> DOC`
    (matches table :112) or add `doc` to :112 Depends — pick one. Add `scode-languages`
    row to 030 table. In `docs/project-structure.md:87` scope rule 7: "only
    `scode-workspace` does *user-document* disk I/O; `scode-index` owns LMDB/watcher."
14. **C15+C16 local contradictions.** `docs/prd/080-ui-nsh.md:23`: move `App.tsx` to repo
    root in the tree (match project-structure:16). `docs/prd/070-extensions.md:59`:
    delete "(ptr,len) -> i32 shared buffer" clause, keeping WIT typed calls, until the
    M4 prototype decides (070:189) — or mark the whole ABI bullet "(provisional)".
15. **§5 P0 testability + §1C TLA label.** Append to each §5 ID above a measurable clause
    and "(test: …)"; for F-90–F-93 drop "(spec)"/"P0 flag" and either promote to real P0
    (M4) or relabel P1 so 010 §6.1 is testable. In `specs/tla/README.md:8` change
    "363 states" → "363 generated / 114 distinct states" (×4 rows, numbers from §1C V12).

Also fix opportunistically: renumber `docs/prd/060-lsp.md:228` open questions 1–4;
`docs/prd/020-ux-spec.md` wireframe (C22) strip OUTLINE/Git/[⌘K] or label "(P1/P2, not v1)";
`docs/prd/080-ui-nsh.md:123` S1 scope Windows to M5 (keep macOS+Linux at M1, per C11).

Print CLAIMS_AUDIT_DONE when finished.