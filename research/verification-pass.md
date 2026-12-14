# Track G — verification pass after corrections

| | |
|---|---|
| Status | Verification complete (read-only inputs; this file is the only output) |
| Owner | Track G worker |
| Last updated | 2026-12-14 |
| Depends on | `research/briefs/G-verification.md`, `research/claims-audit.md` §6, `research/nsh-source-audit.md` §6–§7, `research/fff-integration.md` §8, current `docs/README.md`, `docs/prd/*.md`, `docs/adr/*.md`, `docs/project-structure.md`, `specs/tla/*`, `benchmarks/README.md` |

Method: 9 source reads total (brief, three audits, `docs/README.md`, targeted greps over
`docs/`+`specs/tla/`+`benchmarks/`). Every verdict below cites current `path:line`.
Relative Markdown links were rechecked mechanically this pass: **zero broken links**.
No line-by-line re-audit: rows not listed as remaining issues are taken as landed.

Headline: 11 of 15 claims-audit items fully applied, 4 partial, 0 not applied; all 4 NSH
§7 must-fix groups landed in substance. What remains is mostly stale sentences the edits
missed (one line each, §2/§5) plus one undecided fff option (`FilePickerOptions`
cache/indexing, §3). Nothing found requires redesign; three one-line text fixes should
land before M1 starts (§6).

## 1. Claims-audit top 15 (`research/claims-audit.md` §6): APPLIED / PARTIAL / NOT APPLIED

| # | Item | Verdict | Current evidence |
|---|---|---|---|
| 1 | Trust gate M3→M1 (C10) | APPLIED | `docs/prd/130-roadmap.md:34` M1 scope "Workspace trust gate before the first LSP spawn"; exit test `130-roadmap.md:40`; absent from M3 scope `130-roadmap.md:59-63` |
| 2 | Large-file LSP cap (C7) | APPLIED | `docs/prd/060-lsp.md:95-96` off >20 MB, opt-in full-sync, never >100 MB; mirrored `docs/prd/030-architecture.md:150-151`, `docs/adr/0002-editor-delta-contract.md:21-22`, `docs/prd/010-product-scope.md:107` |
| 3 | Undo eviction (C9) | APPLIED | `docs/prd/080-ui-nsh.md:55-58` keep every tab's Editor, ≤3 files >10 MB, measure RSS/tab in S4, fallback U5; no active+2 MRU rule remains |
| 4 | Folding P1 (C1) | APPLIED | `docs/README.md:86-87` "Folding (P1)" / "Fold data (P1)" in Deferred cells; `docs/prd/010-product-scope.md:103` F-29 = P1. Capability lists (`docs/README.md:21,35`) still name Editor folding — capability, not priority |
| 5 | Settings precedence (C8) | APPLIED* | Order fixed in `docs/prd/010-product-scope.md:150`, `docs/prd/090-workspace-io.md:143`, `docs/prd/030-architecture.md:219-220` (compat < workspace). *Cosmetic residue: duplicate header `030-architecture.md:215-216` (§4) |
| 6 | RSCode prose (C2) | APPLIED | `docs/README.md:30-31` "lower on window only; higher on ready/peak than its measured run" |
| 7 | Gate tiers (C3) | PARTIAL | Tier sentence landed `docs/prd/100-performance.md:157-159`; idle CPU aligned `docs/README.md:108` (hard fail >0.1%). Residual: dogfood `docs/prd/010-product-scope.md:178` "no idle CPU above 0.5%" is a third, unlabelled tier (§2) |
| 8 | RSS fixture (C4) | APPLIED | `docs/README.md:59` uses 100 §2 fixture (10k ws, 1 file, LSP; ≤400 MB hard); 10 MB+50k case demoted to "separate nightly scenario" |
| 9 | research/README duplicate | APPLIED | `research/README.md:1-3` is now "# Research index" with a track table; fff facts live only in `research/fff-analysis.md` |
| 10 | Quick-open/index numbers (C5) | APPLIED | Gate 50 ms `research/fff-analysis.md:88`, cap 500k `research/fff-analysis.md:90`, `docs/adr/0010-file-index.md:26,31`; 200k kept only as RSS probe (`docs/adr/0010-file-index.md:31`) |
| 11 | Highlight budget (C6) | APPLIED | `docs/prd/010-product-scope.md:115` viewport paint ≤2 ms p95; `docs/prd/050-syntax-intel.md:101-103` NSH supplies slice (≈25 ms native/≈4 ms wasm), "We cannot choose the slice"; owner `docs/prd/100-performance.md:59` |
| 12 | SearchCancel + schema (C17/C18) | APPLIED | `docs/prd/120-testing-and-tla.md:89` "planned, M2" mirrors `specs/tla/README.md:12`; anchor fixed `benchmarks/README.md:70` → `#3-definitions` (= `docs/prd/100-performance.md:124`); single-shape note `benchmarks/README.md:74` |
| 13 | Crate graph/disk rules (C13/C14) | PARTIAL | `docs/prd/030-architecture.md:91,105,113` graph+table agree, `scode-languages` row added; disk rule scoped `docs/project-structure.md:87`. Residual: `docs/project-structure.md:53` still draws `SYN --> DOC` against its own table `:71` (§2) |
| 14 | App.tsx + ext ABI (C15/C16) | APPLIED | `docs/prd/080-ui-nsh.md:22` App.tsx "(repo root)" (= `docs/project-structure.md:16`); ABI `docs/prd/070-extensions.md:59-61` marked Provisional, "do not build against `(ptr,len)` details" |
| 15 | P0 testability + TLA label | PARTIAL | TLA fixed `specs/tla/README.md:8-11` "363 generated / 114 distinct" ×4; F-90–F-93 relabelled P1 (M4) `docs/prd/010-product-scope.md:163-166`; 060 questions renumbered 1–4 `docs/prd/060-lsp.md:231-234`; wireframe stripped (§2). Residual: measurable/test sweep incomplete, e.g. F-22 `010:96` numbers without test tag (§2) |

Score: **APPLIED 11, PARTIAL 4 (items 7, 13, 15 + cosmetic on 5), NOT APPLIED 0.**

## 1b. NSH source-audit must-fix (`research/nsh-source-audit.md` §7, order 1–4)

| # | Must-fix | Verdict | Current evidence |
|---|---|---|---|
| N1 | `setValue` does not clear undo; reload = recreate Editor or U5 | APPLIED | `docs/prd/040-editor-substrate.md:172-173` "`setValue` is undoable by design, so external reload must recreate the Editor instance (or use the U5 `replace_document` patch)" |
| N2 | Invert default to echoing-controlled; upstream ask must carry inserted text | PARTIAL | Default inverted `docs/prd/040-editor-substrate.md:72-76`, `docs/adr/0002-editor-delta-contract.md:19-20`, `docs/prd/080-ui-nsh.md:67-69`; ask fixed `docs/adr/0002-editor-delta-contract.md:15-17` (edits carry text, `EditorEdit` shape, echo/ack). Residuals in §2 (040 G6 row, risk tables) |
| N3 | Rewrite definition/completion flows, event table, sync ref pseudocode → async | PARTIAL | Async `docs/prd/040-editor-substrate.md:77-79`, `docs/prd/080-ui-nsh.md:69`; definition hover-only `docs/prd/060-lsp.md:23,141`; request identity `docs/prd/040-editor-substrate.md:98-102`; find cap+error `docs/prd/040-editor-substrate.md:32` (10,000-match cap landed). Residuals: `080:74-75` "exactly once", sync `EditorRef.value().length` `docs/prd/030-architecture.md:154` (§2) |
| N4 | Highlighting: record-only `edited()`, 8-token ceiling, `guess()`, no indent hook | PARTIAL | `docs/prd/050-syntax-intel.md:91` `guess()`; `:96-97` `edited()` record-only/O(edit); `:104-106` 8 token kinds; `:119-121` "no indent-hint API… do not claim it in M1"; `docs/prd/040-editor-substrate.md:36-37` palette/decorations + O(lines) indexes. Residual: AC `050:188` still promises indent (§2) |

Also verified landed from §6 blunt list: snippet wording `docs/prd/040-editor-substrate.md:35`
(insertion one undo step, later typing coalesces); UTF-8/UTF-16 scoped `docs/prd/030-architecture.md:110`;
DockArea keep-mounted priced `docs/prd/080-ui-nsh.md:55-58` (see item 3).

## 2. Contradiction re-scan — remaining issues only

1. **Mode default — stale uncontrolled advice (worst residue).** §5.1/ADR-0002/080 now say
   echoing-controlled by default, but four sentences still prescribe the old default:
   `docs/prd/040-editor-substrate.md:49` (G6: "Prefer uncontrolled + `value()` pull; use
   controlled only for small files" — the exact inversion §5.1 forbids),
   `docs/README.md:207` ("use uncontrolled + pull for large files"),
   `docs/prd/080-ui-nsh.md:175` and `docs/prd/130-roadmap.md:169` (same mitigation in risk tables).
   An implementer reading G6/R3 alone builds the dangerous mode.
2. **Request discipline — "exactly once" survived.** `docs/prd/080-ui-nsh.md:74-75` still says
   "call `present*`/`hide*` exactly once per id", against the corrected rule in
   `docs/prd/040-editor-substrate.md:101-102` (Editor drops stale answers; hide only on
   completion/definition). Same file pair, opposite protocols.
3. **Indent claims — AC contradicts the caveat.** `docs/prd/050-syntax-intel.md:119-121` says
   no indent hook, "do not claim it in M1", but acceptance `050:188` requires
   "Folds/indent/brackets work for Rust/TS/Python/Go", and `docs/prd/130-roadmap.md:47`
   scopes "folds/indent/brackets" into M2 unqualified. Also lingering: `docs/prd/050-syntax-intel.md:30,42`
   still list indent data / `indents.scm` as deliverables.
4. **Crate graph — fixed in 030, not in project-structure.** `docs/project-structure.md:53`
   `SYN --> DOC` contradicts `docs/prd/030-architecture.md:105,112` and project-structure's own
   table `:71` (`scode-syntax` depends on proto+tree-sitter). One-line delete.
5. **Budgets — two unreconciled tiers left.** (a) `docs/prd/010-product-scope.md:178` dogfood
   "no idle CPU above 0.5%" vs hard gate 0.1% (`docs/prd/100-performance.md:35`,
   `docs/README.md:108`): 0.3% passes dogfood, fails gate. (b) Multi-caret: F-22
   "1k cursors ≤50 ms" `docs/prd/010-product-scope.md:96` vs typing p95 30 ms
   `docs/prd/100-performance.md:46` — plausibly different verbs (spawn vs type), never stated.
6. **Platform scope — mostly fixed, two leaks.** S1 split correct:
   `docs/prd/080-ui-nsh.md:126-127` (macOS+Linux at M1; S1w Windows at M5). Leaks:
   `docs/prd/040-editor-substrate.md:190` exit line "IME matrix passes (macOS/Linux/Windows)"
   with no M5 qualifier, and `docs/prd/090-workspace-io.md:206` external-change flows
   "on macOS/Linux/Windows" inside an M3-era chapter — both imply Windows before M5.
7. **Async residue (minor).** `docs/prd/030-architecture.md:154` invariant still reads
   `EditorRef.value().length` synchronously; `docs/prd/090-workspace-io.md:102` "Pull
   `EditorRef.value()` once" omits the await. Prose-level, but §5.1 made await+recheck-revision
   normative (`docs/prd/040-editor-substrate.md:77-79`).
8. **Terminology (minor, unchanged).** One object, three names persist: "shadow document"
   `docs/README.md:258`, "shadow text" `docs/prd/030-architecture.md:34,111`, TLA `DocSync`
   (`specs/tla/README.md:8`); `ShadowDoc::{observe,apply_local,…}` `docs/project-structure.md:68`
   vs TLA actions `Observe/Drain/Resync/Send` still unmapped in docs. MB (budgets,
   `docs/prd/100-performance.md:33-34`) vs MiB (vendor, `docs/README.md:29-31`) still mixed
   with no conversion note located in 100 §3.

Checked and now consistent (no action): feature priority vs milestones (folding P1 at M2
`docs/prd/130-roadmap.md:47`, outline "stays P1, after M2" same line, multi-window P2
`130-roadmap.md:61`); wireframe chrome (no OUTLINE/⌥main/[⌘K] remains in
`docs/prd/020-ux-spec.md`); token classes (§1b N4); settings order (§1 item 5); update
policy (`docs/prd/110-security.md:91-92` off by default, `docs/prd/080-ui-nsh.md:152-153`
"hosted… off by default", `docs/prd/130-roadmap.md:116` D5 enables checks explicitly).

## 3. fff integration vs `research/fff-integration.md` §8 — drift check

| §8 decision | Docs home | Verdict |
|---|---|---|
| Exact pin/features: `fff-search = "=0.12.0"`, `ripgrep,gitoxide`, no `zlob`/`libgit2`, no direct `fff-grep` (§8.1; `research/fff-integration.md:16`) | `docs/adr/0010-file-index.md:17-19`, `docs/prd/090-workspace-io.md:60-61,86` | APPLIED verbatim |
| Never `init_tracing`/`install_panic_hook`; SIGSEGV/panic self-test (§8.2 step 7, §8.4) | `docs/adr/0010-file-index.md:20-22`, `docs/prd/090-workspace-io.md:61-62` | APPLIED |
| LMDB layout `lmdb-v1/{frecency,queries}` + fingerprinted snapshot, ≤24 MiB (§8.2 step 2; `:93`) | `docs/prd/090-workspace-io.md:65-69`, `docs/adr/0010-file-index.md:23-25` | APPLIED (24 MiB matches two-env erase-threshold budget, `research/fff-integration.md:93`) |
| Trait: `wait_ready` (3-state), paged+abort `search_text`, `record_open`, `reset_persistent`, `IgnoreIndex` (§8.2) | `docs/adr/0010-file-index.md:14-16,28-29`, `docs/prd/090-workspace-io.md:58-59` | APPLIED in ADR/090. PARTIAL: `docs/project-structure.md:69` trait sketch still lists only `open/search_paths/search_text/watch/stats` |
| Ignore gap Q1: post-filter vs walker patch — spike decides (§8.3) | `docs/prd/090-workspace-io.md:79-81` post-filter + "M1 spike decides" | APPLIED as spike. Wording tension: `:78` "index must not include ignored files" vs `:80` post-filter (excluded files *are* indexed until filtered) — §5 fix 8 |
| Debounce Q2: fff 50 ms vs PRD 75 ms (§8.3) | `docs/prd/090-workspace-io.md:73-74` "fff debounces 50 ms, we coalesce to a 75 ms UI batch" | APPLIED (coalesce option taken). Residue: `:41` still describes a scode `notify` watcher at 75 ms — two watcher stories in one chapter (§5 fix 9) |
| Cap: wrapper-enforced 500k, fff has none (§8.2) | `docs/adr/0010-file-index.md:26`, `docs/prd/090-workspace-io.md:71-72` | APPLIED; docs soften "refuse" to throttle/on-demand beyond cap — acceptable, but say "degrade" explicitly |
| `FilePickerOptions`: `enable_mmap_cache:false`, `enable_content_indexing:false`, `cache_budget: zero()`-first, `Neovim` mode (§8.2 step 4; `:16,237,248-249`) | — | **NOT APPLIED / DRIFT.** No `FilePickerOptions`, cache budget, or content-indexing decision anywhere in `docs/adr/0010-file-index.md` (decision list `:14-31`) or `docs/prd/090-workspace-io.md:58-62`. Default `cache_budget: None` auto-sizes (≤128 MiB counted >50k files, `research/fff-integration.md:276`) and would put the ADR RSS gate (`docs/adr/0010-file-index.md:31`, ≤80 MB @200k) at risk by default — exactly what §8.2 step 4 exists to prevent |

## 4. New issues introduced by the edits

- `docs/prd/030-architecture.md:215-216`: duplicated header "Layers, highest wins: /
  Highest wins:" — the precedence edit pasted over, not replaced.
- The mode inversion edited the normative sections (§5.1, ADR-0002, 080 §5) but not the
  gap/risk tables (040 G6, README risks, 080/130 risk rows) — §2 item 1. Classic
  partial-sweep defect; same shape as the crate-graph fix (030 done, project-structure not).
- No broken links (mechanical recheck this pass); 060 renumbering and wireframe cleanup
  landed without dangling references. TLA counts, schema anchor, SearchCancel label all
  consistent across docs/specs/benchmarks.
- Nothing else new: no invented numbers found in edited lines; every changed budget
  traces to its owner section (100 §2, ADR-0010, ADR-0002).

## 5. Top 10 remaining fixes (ranked; exact replacement text)

1. **Mode default (§2.1).** `docs/prd/040-editor-substrate.md:49` workaround → "Echoing
   controlled by default (§5.1); uncontrolled only after U1(a) or read-only/large with a
   measured cap". Apply same swap to `docs/README.md:207`, `docs/prd/080-ui-nsh.md:175`,
   `docs/prd/130-roadmap.md:169` mitigations.
2. **Indent AC (§2.3).** `docs/prd/050-syntax-intel.md:188` → "Folds/brackets work for
   Rust/TS/Python/Go (JSON/Markdown folds only); grammar indent only if U10 lands —
   otherwise Editor `autoIndent` verified per language". Qualify `docs/prd/130-roadmap.md:47` likewise.
3. **"Exactly once" (§2.2).** `docs/prd/080-ui-nsh.md:74-75` → "Completion/inline/definition
   carry Editor request ids; the Editor drops stale answers itself (040 §5.3). Cancel the
   LSP token on new keystrokes; `hide*` the old id for completion/definition only."
4. **fff options (§3).** Add to `docs/adr/0010-file-index.md` decision list (after `:19`):
   "`FilePickerOptions`: `enable_mmap_cache=false`, `enable_content_indexing=false`,
   `cache_budget=ContentCacheBudget::zero()` until benched (Q4/Q5), `mode=Neovim`,
   `follow_symlinks=false`, `watch=true`." Mirror one line in `docs/prd/090-workspace-io.md:62`.
5. **Crate graph (§2.4).** Delete `docs/project-structure.md:53` (`SYN --> DOC`); `LANG --> SYN`
   already at `:62` — no replacement needed.
6. **Idle-CPU tier (§2.5a).** `docs/prd/010-product-scope.md:178` → "no idle CPU above
   0.1% hard gate (100 §2)" — or label 0.5% as a dogfood-only warning tier in 100 §2.
7. **P0 sweep remainder (§1 item 15).** Append "(test: …)" + measurable clause to rows
   still lacking them, starting F-22 `docs/prd/010-product-scope.md:96` — and there
   reconcile: "1k-caret spawn ≤50 ms; typing p95 ≤30 ms (100 §2)".
8. **Ignore wording (§3).** `docs/prd/090-workspace-io.md:78` → "Excluded files may enter
   the index; `search_paths`/`search_text` post-filter with the same rules (M1 spike:
   post-filter vs walker patch)". Delete "must not include".
9. **Watcher story (§3).** `docs/prd/090-workspace-io.md:41`: prefix "Pre-fff fallback
   watcher:" so §3 (notify) and §4 (fff callback, `:73-74`) read as primary+fallback.
10. **Cosmetics bundle.** `docs/prd/030-architecture.md:215` delete duplicate line;
    `:154` → "`await EditorRef.value()` length …"; `docs/prd/090-workspace-io.md:102`
    → "Pull `await EditorRef.value()` once".

## 6. Verdict

**Safe to start M1: no architectural blocker remains — land fixes 1–4 above first (all
one-line doc edits in the same PR); the only hard gate is the U1 delta event at M1 exit
(`docs/adr/0002-editor-delta-contract.md:15-17`), not at M1 start.**

VERIFY_DONE