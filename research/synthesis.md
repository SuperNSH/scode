# Track S — Synthesis and PRD review

- Status: orchestrator review; **not** a spec. Drives the next edit pass.
- Owner: pi orchestrator.
- Last updated: 2026-12-14.
- Depends on: `AGENTS.md`, `research/{reference-mining,web-research,nsh-integration}.md`, `docs/README.md`, `docs/prd/*`, `docs/adr/*`, `docs/project-structure.md`, `specs/tla/*`, `benchmarks/README.md`, nsh-base 0.9.0 crate source on this machine.
- Timebox hit: research was cut by the caller. Items marked **[unread]** were not verified in this session; items marked **[verified]** were read from a file on disk. No numbers below are invented; unmeasured values are UNKNOWN with the test that would measure them.

---

## 1. Verdict

**Yes, with conditions — the PRD is internally consistent enough to start M1, and it is appropriately scoped.** The single most important fact in the whole set is verified from source, not from docs: `nsh-base-0.9.0` ships a real `Editor` with rope buffer, multi-caret, LSP-shaped completion/definition/hover/code-action events, a snippet session, `edit()`, `fold_ranges`, and an off-engine-thread `EditorHighlighter` trait that already receives `EditorTextEdit` (tree-sitter-shaped `InputEdit`) per change. ADR-0001 (use the built-in Editor) is the right call and the rest of the document set coheres around it.

- **Biggest strength:** every budget names a method and a gate, and the scope doc gates features (`010 §2`). The Rust-cores / TSX-shell / thin-nshm split (ADR-0003) is enforceable (`cargo tree` rule in `030:117`) and matches how NSH actually works (engine thread, one commit per turn).
- **Biggest weakness:** the PRD's core large-file mitigation ("use uncontrolled mode to avoid whole-value copies per keystroke", `ADR-0002:22`, `040:71`, `080:66`) is **false against `nsh-base-0.9.0` source** — and actively harmful to memory. `controller.rs:636,867,1394,1605-1629` calls `report_text()` unconditionally on every edit, materializing the entire rope via `st.buffer.text()`, and when uncontrolled (`value` never echoed back), pushes up to `UNECHOED_LIMIT = 64` (`controller.rs:34`) full document copies into `st.unechoed` (**640 MB on a 10 MB file after 64 keystrokes**, blowing G4's 400 MB budget before LSP even starts). Meanwhile, `controller.rs:625` *already* computes `Outcome::Edited(changes)` and routes `EditorTextEdit`s to `EditorHighlighter`. The upstream patch is therefore both smaller and far more urgent than written: emit `EditorEvent::Edit(changes)` and skip `report_text()` / `st.unechoed` when uncontrolled or unlistened. ADR-0002's fallback ladder should be flipped: **upstream delta + uncontrolled-no-copy patch first, diff second**.

Secondary weakness: "one fact, one home" is violated in several places (§2), and several claims about the Editor are already stale against 0.9.0 source (snippets are supported; composition state exists internally).

---

## 2. Corrections

Format: `path:line` → quote → why wrong → proposed fix. Ordered by impact.

### 2.1 Wrong or stale against nsh-base 0.9.0 source [verified]

1. `docs/adr/0002-editor-delta-contract.md:22`, `docs/prd/040-editor-substrate.md:71-73`, `docs/prd/080-ui-nsh.md:66-67` → "Prefer uncontrolled Editor mode + `value()` pull for files > 256 KB" to avoid whole-value `onChange` cost.
   **Wrong (and a memory bomb on 0.9.0):** `nsh-base-0.9.0/src/editor/controller.rs:34,636,867,1605-1629` calls `report_text()` unconditionally on every edit (`SharedString::from(st.buffer.text())`), and when uncontrolled (`value` is never echoed back), retains up to `UNECHOED_LIMIT = 64` full document clones in `st.unechoed` (~640 MB on a 10 MB file after 64 edits).
   **Fix:** add "gate `report_text()` / `unechoed` when uncontrolled or unlistened" to the M1 upstream patch alongside the delta event; verify RSS after 100 edits in S4.

2. `docs/prd/040-editor-substrate.md:85`, `docs/prd/060-lsp.md:125` and `:225` → "`onCompletionAccept`: apply `textEdit` if server provided" / "snippets are expanded by the Editor or by us (P0: plain insert; P1: snippet support if Editor accepts)" / open question 1.
   **Wrong (causes double-insert + misses built-in snippets):** `nsh-base-0.9.0/src/editor/completion.rs:26-34,146-147` already applies `insertText` over `range` at every matching caret as one undo step AND natively expands LSP snippets with Tab/Shift+Tab placeholder walking (`snippet.rs`) when `kind == Snippet`. Calling `EditorRef.edit()` in `onCompletionAccept` would insert twice; note also `EditorCompletionItem` (`completion.rs:76-103`) has no separate `insertTextFormat` field, so `kind == Function` items carrying LSP snippets need either mapping or an upstream `insert_text_format` field.
   **Fix:** remove `EditorRef.edit()` from `onCompletionAccept` (apply only `additionalTextEdits` if any); make LSP snippet completion **P0**; delete `060:225`; update `010:106` (F-32); log upstream ask for `insert_text_format` independent of `kind`.

3. `docs/prd/040-editor-substrate.md:42` (G2) and `docs/prd/080-ui-nsh.md:96` → "No documented `onCompositionChange`/`commitComposition` on Editor" / "Editor lacks composition events".
   **Partly wrong:** the Editor *has* composition state (`controller.rs:114-115 composition_rev`, `st.composition`), renders it (`view.rs:1391,1727`), and a `composition` part; only the **event to the app** is missing. The gap is narrower than written.
   **Fix:** reword G2 to "composition state is internal; no app-facing event" and shrink the upstream ask to "expose `composition_rev` as an event" — a smaller PR.

4. `docs/prd/040-editor-substrate.md:75-76` → "Programmatic edits use `ref.edit(edits)`; the engine reports them back to `scode-doc` with the same transaction id so the next `onChange` reconciles".
   **Unsupported:** `EditorRef::edit` (`mod.rs:581-583`) applies edits as one undo step and returns nothing; there is no transaction id in the public API. The reconciliation described cannot be built as written.
   **Fix:** have `scode-native` wrap `edit()` and record the edits it passed (the caller already knows them); drop "engine reports back with transaction id". Same for `docs/prd/030-architecture.md:138-139` ("the caller also tells `scode-doc`" — that part is right; remove any implication the Editor echoes ids).

5. `docs/prd/050-syntax-intel.md:90-91` → "Incremental edits: from `scode-doc` deltas when available; otherwise from the Editor's edit events. If the highlighter sees a revision gap, it re-parses".
   **Already solved upstream:** `EditorHighlighter::edited(&EditorTextEdit)` (`highlighter.rs:30-36`) delivers the edit shape directly to the highlighter off the engine thread; `EditorText::rope()` supports `parse_with` chunked reading. No `scode-doc` delta, no gap logic, no own diff is needed for the highlighter.
   **Fix:** rewrite §4 "Incremental edits" to use `EditorTextEdit` as the only source; delete open question 2 (`:185-186`). Keep the revision-gap path only for *injections* if a layer outlives its tree.

6. `docs/prd/050-syntax-intel.md:92` and `:151` → "Budget: ≤ 8 ms per slice … at most one slice per frame" / "Highlight slice per frame ≤ 2 ms p95 (amortized 8 ms)".
   **Conflicts with the pipeline:** NSH drives the slice: `SLICE = 25 ms` off-thread, `4 ms` on wasm (`highlight.rs:59-64`); the highlighter gets `budget: Duration` and must return within it. scode cannot choose 8 ms; it must honour the budget it is given and return `false` to be called again.
   **Fix:** state the contract as "return within the supplied `budget`, at least one line per call"; keep 8 ms as a *bench target for a 1k-line file*, not a frame-slice law.

7. `docs/prd/050-syntax-intel.md:183-184` → "Does `register_highlighter` allow returning tokens for a range, or only whole visible text?"
   **Answered by source:** `highlight(text, last_line, budget, tokens: &mut EditorTokens)` — tokens are given per line via `EditorTokens::line(line, ranges)`; the pipeline moves them with edits. **Fix:** close the question; replace with "verify token-move behaviour on multi-caret edits in S1".

8. `docs/adr/0001-editor-substrate.md:8-10`, `docs/prd/040-editor-substrate.md:13` → "Apache-2.0" / "rope buffer via ropey".
   **Verified correct** (`nsh-base-0.9.0/Cargo.toml`: `license = "Apache-2.0"`, `ropey = "1.6"`, `rust-version = "1.97"`, edition 2024). **Add:** `rust-version = "1.97"` is the real MSRV floor; `docs/prd/030-architecture.md:246` says "MSRV pinned" without a number. **Fix:** pin MSRV = 1.97 (or whatever `nsh-core 0.9.0` requires) in 030 §11.

### 2.2 Broken links and dangling names [verified by existence check]

9. `docs/README.md:262` → `[fff-analysis.md](../research/fff-analysis.md)` — **file does not exist** (`research/` contains only `reference-mining.md`, `web-research.md`, `nsh-integration.md`, `README.md`, `briefs/`). The brief listed it as required reading; it was never produced. **Fix:** either produce it (a short note from `references/fff`: workspace `0.12.0`, crates `fff-core` is actually package name **`fff-search`** — see next item) or remove the link and fold the fff facts into ADR-0010.

10. `docs/adr/0010-file-index.md:14`, `docs/prd/090-workspace-io.md:58`, `docs/project-structure.md:69` → "`fff-core`".
   **Wrong crate name:** `references/fff/crates/fff-core/Cargo.toml` has `name = "fff-search"`, version `0.12.0`, MIT; `fff-grep` is `0.12.0`, MIT. Not published-crate status is UNKNOWN (no `crates.io` check in this session). **Fix:** use `fff-search` (or a git/path pin) everywhere; add the exact pin source to ADR-0010.

11. `docs/prd/010-product-scope.md:176` → "TLA+ models `BufferEdit`, `SaveWatch`, `LspSync`" — there is no `BufferEdit` spec; the spec is `DocSync.tla` (`specs/tla/README.md:8`). **Fix:** rename to `DocSync`.

12. `docs/prd/100-performance.md:121` → `"method": "docs/100-performance.md#keystroke"` — wrong path (file is `docs/prd/100-performance.md`) and no `#keystroke` anchor exists. `benchmarks/README.md:66` uses the correct path but a `#definitions` anchor that also does not exist as a heading id. **Fix:** use heading-generated anchors (`#3-definitions`) or add explicit anchors.

13. `docs/prd/120-testing-and-tla.md:90` → "each has a `README.md` with bounds and a traceability table" — only `specs/tla/README.md` exists; individual specs have no README. **Fix:** say "the shared README holds bounds and traceability" or add per-spec files.

14. `research/README.md:7-10` → all tracks "pending"; **stale** — A, B, C files exist with status lines. **Fix:** update statuses (not my file to edit).

### 2.3 Contradictions between documents [verified]

15. Idle memory: `docs/README.md:57` "≤ 150 MB RSS idle" vs `docs/README.md:105` "Idle RSS (no file) ≤ 120 MB" vs `docs/prd/100-performance.md:30` "p95 120 MB, hard fail 150 MB". **Not wrong, but three phrasings of one fact.** **Fix:** README §4 G4 should say "p95 ≤ 120 MB, hard fail 150 MB (100 §2)" and link.

16. Cold start: `docs/README.md:99` "≤ 300 ms (M1 8-core baseline: ≤ 200 ms)" — the 200 ms figure appears nowhere in `100-performance.md` (which says p50 300 / p95 450 / hard 700 for cold→interactive) and contradicts "≤ 300 ms". **Fix:** delete the parenthetical or add the M1 baseline row to 100 §2 with a method.

17. Database policy: `docs/prd/030-architecture.md:234` "No database in v1. SQLite only if…" vs `docs/prd/090-workspace-io.md:62` "fff's LMDB under `workspaces/<hash>/index`" vs `docs/adr/0008-state-storage.md:14`. LMDB *is* a database in v1. **Fix:** reword 030 to "no SQLite; LMDB only inside `scode-index` as an external, resettable cache".

18. Update policy: `docs/prd/010-product-scope.md:205` "updates are opt-in" vs `docs/prd/110-security.md:90` "Updates are opt-in at first run? Default: check on launch…" vs `:97` "update check (opt-out)" vs `:125` "opt-in update check". Three positions in two files. **Fix:** pick one (recommend: check-on-launch **off** by default for v1, matching G7 "offline-first" and the socket-audit acceptance in `010:179`), then align 010, 110 and the D5 demo.

19. Multi-window: `docs/prd/010-product-scope.md:88` "F-12 Multi-window P2" vs `docs/prd/130-roadmap.md:58` "multi-window? (P1)" in M3. **Fix:** roadmap yields to scope doc; remove from M3.

20. Outline: `docs/prd/010-product-scope.md:138` F-63 P1 vs `docs/prd/130-roadmap.md:44` "outline panel" inside **M2** scope. **Fix:** either drop from M2 or promote F-63 to P0 with acceptance criteria.

21. Keymap chords: `docs/prd/020-ux-spec.md:140` "single-chord only in v1 except the two Ctrl+K chords explicitly listed" — only **one** Ctrl+K chord is listed anywhere (`010:56` Ctrl+K Ctrl+I hover; the 020 table has none). **Fix:** add the chords to the 020 table or drop the sentence. Also note the hover chord is Linux/Windows-only; macOS binding is unstated.

22. Windows scope: `docs/README.md:90` lists "Windows x64" under **MVP In** platforms; `docs/prd/010-product-scope.md:198` says P1 (M5); `docs/README.md:188` M5 = Windows. **Fix:** README §6 should list Windows under Deferred.

23. Diagnostics debounce: `docs/prd/010-product-scope.md:117` "debounce 150 ms" vs `docs/prd/060-lsp.md:113` "Debounce rendering 50 ms". **Fix:** 060 owns it; 010 should cite "per 060 §6".

24. **Undo wiped on tab switch:** `docs/prd/080-ui-nsh.md:55-57` "limit to active + 2 MRU to bound memory; others re-create on activation" directly contradicts `040:160` ("Undo is the Editor's") and `020` Principle 7 ("Undo is sacred") — destroying the Editor after 2 tab switches loses the tab's undo stack (while `010` F-05 promises 50 tabs). **Fix:** either keep tab Editor state alive (and measure its idle memory in S4) or ask upstream for serializable undo history / detached buffer state.

25. **Settings precedence inverted:** `docs/prd/030-architecture.md:208-212` and `docs/prd/090-workspace-io.md:131-132` list "highest wins: … 3. Workspace `.scode/settings.json`, 4. Folder compatibility `.vscode/settings.json`", making read-only `.vscode` compat override `.scode/settings.json`. **Fix:** put `.vscode/settings.json` *below* `.scode/settings.json` (defaults < user < `.vscode` compat < `.scode` workspace < env).

26. **Crate graph and disk-access rules contradict themselves:** `docs/prd/030-architecture.md:91` and `docs/project-structure.md:53` draw `SYN --> DOC`, while the tables right below (`030:107`, `project-structure:71`) omit `doc` from `scode-syntax`'s dependencies (and `030` omits `scode-languages` entirely). `docs/project-structure.md:87` states "`scode-workspace` is the only crate that touches disk", directly contradicted by `scode-index` (LMDB + watcher) and `scode-ext` (`.scx` + KV). `docs/prd/080-ui-nsh.md:22-23` places `App.tsx` under `src/App.tsx`, while `project-structure:16` (and verified `nsh init`) places it at repo root `App.tsx`. **Fix:** align all three diagrams/tables, scope rule 7 to "user document I/O", and put `App.tsx` at root.

27. **Extension ABI self-contradiction:** `docs/prd/070-extensions.md:59-60` specifies "Component model (WIT) with a JSON payload for v1 … host functions are `(ptr,len) -> i32` with a shared buffer". WIT generates typed canonical-ABI bindings, not raw `(ptr,len) -> i32` shared-buffer calls (core-WASM/Extism style), and `:190` admits the choice is still open. **Fix:** pick one cleanly (WIT typed records, no manual `(ptr,len)`) or mark ABI provisional until M4 prototype.

28. **Large-file LSP policy vs ADR-0002:** `docs/prd/010-product-scope.md:107` and `040:125` disable LSP by default > 20 MB, yet `docs/adr/0002-editor-delta-contract.md:20` and `060:94-95` prescribe full-sync LSP (sending > 20 MB of JSON every 150 ms!) above 20 MB. **Fix:** above 20 MB LSP is off unless explicitly opted in, and never full-syncs > 20 MB over stdio.

29. **Arithmetic / scope drift in `docs/README.md` & `020-ux-spec.md`:** `docs/README.md:29-30` claims RSCode's internal budget table `(0.66 s window, 2.89 s ready, 228 MiB peak)` is "even lower" than `(0.83 s / 1.9 s / 199 MiB)` — `2.89 s > 1.9 s` and `228 > 199`; only window time is lower. `docs/README.md:84` puts Folding in MVP (P0), while `010:103` marks F-29 Folding **P1**. `docs/prd/020-ux-spec.md:29,38,41` draws `[⌘K]`, `OUTLINE` (P1) and `⌥ main` (Git status, P2/excluded) in the v1 chrome diagram. `docs/prd/130-roadmap.md:58` defers Workspace trust (`010:153` P0) to M3 even though LSP spawns in M1/M2. **Fix:** fix the README prose, align Folding P0/P1, strip Git/`[⌘K]` from the v1 wireframe, and pull the trust gate into M1 task 7.

### 2.4 Claims research does not support, or supports only as "claimed" [verified against research files]

30. `docs/README.md:36-37` → "ast-grep's Rust rewrite of tree-sitter reports ~30% faster parsing and ~22% end-to-end."
   **Misleading per research B §2.2/D4:** the rewrite is **parser-only +29.74%**, **not a drop-in editor runtime** (native WASM grammar loading and incremental old-tree reuse were **removed**), and end-to-end gains came from a batch tool. Citing it as motivation for an IDE is wrong-scope. **Fix:** delete the sentence or replace with "ast-grep (MIT) provides structural search; its tree-sitter fork targets batch analysis, not editors (research B §2.2)". Also `docs/prd/050-syntax-intel.md:188-189` open question should state the fork *dropped incremental parsing*, which likely disqualifies it for `scode-syntax` outright.

31. `docs/prd/070-extensions.md:138-141` and `docs/prd/100-performance.md:70-74` → WASM budgets "RPC ≤ 2 ms p95", "cold host start ≤ 150 ms", "50 ms cold start per extension" (`010:163`).
   **Unsourced:** research B §4.3 found **no** primary Wasmtime component compile/instantiate/cold-start numbers; Extism's 224 µs/64 KiB is bulk copy, not WIT calls. These are fine as *targets* but must be labelled **proposed** with the measuring spike named (S8), per `AGENTS.md` "never invent numbers". **Fix:** add "(proposed; measured in S8)" and a row in `benchmarks/README.md §4` scenario 10.

32. `docs/prd/100-performance.md:39-49` — every p50 in the Editing table (6, 10, 6, 3, 10, 5, 10, 60, 800, 5, 50 ms) has **no source and no prior measurement**; only p95 gates matter. **Fix:** either mark the p50 column "expected, to be replaced by first harness run" or remove it until `benchmarks/results/` exists. `benchmarks/README.md:96` already says vendor claims are "claimed" — apply the same rule to our own p50s.

33. `docs/prd/110-security.md:79` → "Zed crates are GPL-3.0: do not depend" — correct, but `research/reference-mining.md` §2.3 Q8 counts **211 GPL / 20 Apache-2.0** crates and the Apache list is UNKNOWN. **Fix:** add "20 Zed crates are Apache-2.0; list UNKNOWN until `rg -l 'license = "Apache-2.0"' references/zed/crates/*/Cargo.toml` is run and recorded".

34. `docs/prd/090-workspace-io.md:41` → "`notify` + `notify-debouncer-full` (the same family fff uses)". **Verified:** fff uses `notify 9.0.0-rc.8` and `notify-debouncer-full` re-packaged as `fff-notify-debouncer-full 0.9.4` (`references/fff/Cargo.toml`). **Add:** fff-core registers a **SIGSEGV handler** via `signal-hook-registry` on unix (`fff-core/src/log.rs:67-74`) — process-wide signal disposition inside our single app process (ADR-0006). This is a **new risk** (§8 N1) and a `cargo feature` question for the fff integration spike.

### 2.5 TLA+ spec defects [verified by reading `specs/tla/*.tla`]

35. `specs/tla/DocSync.tla:75` → `SendOnlyWhenSynced == serverRev > 0 => TRUE` — a tautology; the comment says "Nothing is sent to the server while the mirror lags" but the invariant does not express it. **Fix:** `SendOnlyWhenSynced == serverRev > 0 => ~pending` (or drop `pending` before `Send` in the action, which `Send` already does via `~pending`).

36. `specs/tla/SaveWatch.tla:89` → `NoSilentOverwrite == consented => conflict = FALSE` — trivially true because `KeepMine` sets both together; it does not state "no overwrite without consent". **Fix:** add a `wroteOver` history flag set by `Save` when `diskRev # baseRev`, invariant `wroteOver => consented`.

37. `specs/tla/ExtRpc.tla:77` and `:80` → `DoneDisjointTimedOut` and `TimedOutNeverDone` are the **same invariant** (`done \cap timedOut = {}`). **Fix:** delete one; add the missing "at-most-once" invariant the README promises (`NoDoubleDone == done \subseteq Ids` is also trivial). Model side effects with a `appliedCount[id] \in 0..1`.

38. `specs/tla/LspSync.tla:61-63` → `Respond(r)` changes nothing — responses are not modelled, so "no stale apply" cannot fail. **Fix:** record `respondedAt[r] = clientVer` and require `Apply` only when `respondedAt[r] = clientVer` (the stale-drop rule the PRD depends on).

39. `specs/tla/README.md:8-11` says "TLC green" — **not re-run in this session** (Java/tla2tools present but `run.sh` not executed). **Mark UNKNOWN** until `./tools/tla/run.sh` output is pasted into the README. Also `specs/tla/run.sh` iterates `./*.cfg` from the *current* directory while `tools/tla/run.sh` `exec`s it with `$(dirname $0)` resolution — running `tools/tla/run.sh` from repo root will find no `.cfg`. **Fix:** `cd "$(dirname "$0")"` in `specs/tla/run.sh`.

---

## 3. Research → decision trace

| Finding (source) | Decision it changed / confirms | Where it lives |
|---|---|---|
| `nsh/base` ships a built-in Rust `Editor` (ropey rope, multi-caret, IME via native input at caret, fold, find, LSP-shaped events) — **[verified]** `nsh-base-0.9.0/src/editor/mod.rs:1-10`, `research/nsh-integration.md` §S2 | Build on the Editor; do not build a text engine, no Skia/canvas editor | ADR-0001; `040 §1`; README B1 |
| No Skia `ParagraphBuilder`/`FontMgr` in NSH 0.9.0; canvas has no paragraph layout/hit-testing — `research/nsh-integration.md` S0 | Canvas only for minimap/overlays | README §10 "No canvas editor"; ADR-0001 alt. 3 |
| `EditorHighlighter` receives `EditorTextEdit` per change, off the engine thread, with a `Duration` budget — **[verified]** `highlighter.rs:25-45`, `highlight.rs:59-64` | tree-sitter highlighter gets edits for free; **drop own diff/gap logic** (correction 5, 6) | `050 §4` (to rewrite) |
| Editor has internal `Change` records and composition state; public `onChange` is whole-text only — **[verified]** `controller.rs:1605-1629`, `:625-636` | Upstream ask = emit existing `Change`s + `composition_rev` as events (small patch), diff fallback second | ADR-0002 (to reorder); `040 §3` G1/G2 |
| Editor expands LSP snippets on accept — **[verified]** `completion.rs:29-31` | LSP snippets are P0 | `060 §6` Completion; `010` F-32 |
| nsh-base is Apache-2.0, MSRV 1.97, edition 2024 — **[verified]** `nsh-base-0.9.0/Cargo.toml` | Fork is license-permitted as last resort; pin MSRV | ADR-0001 Consequences; `030 §11` |
| Zed is GPL-3.0-or-later (211/231 crates; 20 Apache) — `research/reference-mining.md` §2.3 Q8 | Learn patterns (rope bitmaps, capability granter, drop-cancels-request), never depend | `110 §6`; borrow list A §4 |
| VS Code Code-OSS MIT; Lapce Apache-2.0 with MPL-derived syntax files; RSCode Apache-2.0; ast-grep MIT — `reference-mining.md` §2.x Q8 | `110 §6` allowlist; copy builder habits from VS Code; avoid Lapce syntax files | `110 §6`; `prd/110` license allowlist |
| ast-grep Rust tree-sitter fork **removed** incremental reuse and WASM grammar loading — `research/web-research.md` §2.2 | Not a candidate for the editor parse path; ast-grep used only for structural search (MIT library) | `050 §6`, open question 4 → close |
| Wasmtime component cold-start/instantiate/call latency: **no primary numbers found** — `web-research.md` §4.3, Appendix | Extension budgets in 070/100 are **proposed**; S8 must measure before M4 | `070 §8`; `100 §2 Extensions` |
| RSCode measured (self-published, method disclosed): window 0.83 s, ready 1.94 s, footprint 199 MiB vs VS Code 1.10/12.57/1153 — `web-research.md` §6.1, D8 | Startup budgets in 100 §2 are *our* targets, not derived from RSCode; three endpoints required (first frame / interactive / settled) | README §2 caveat (present); `100 §3` |
| NSH engine: 200-node TSX update 0.77 ms JS / 0.36 ms core; at 20k updates/s NSH 73–78% core vs GPUI Fast 25% — `nsh-integration.md` §1.6 | Hot trees in Rust or animated values; diagnostics/decorations batched ≤ 30 Hz | `080 §10`; `100 §8` |
| Headless `nsh test` has approximate text engine; screenshots only on real platforms; TUI Cell JSON is CI-friendly — `nsh-integration.md` §2.4 | CI = headless + TUI cells + `xvfb-run --target linux`; perf wall-clock only on dedicated runners | `120 §7`; `080 §8` |
| First-party app may omit `capabilities` (trusted); runtime-loaded `.nshpkg` inherits host grants; sandbox defaults heap 256 MB / 2 s per call — `nsh-integration.md` §1.5 | scode omits `capabilities`; extensions get host bridge only | `080 §9`; `070 §11`; R9 |
| fff: package `fff-search` 0.12.0 (MIT), LMDB via `heed`, notify-debouncer, SIGSEGV handler on unix — **[verified]** `references/fff/crates/fff-core/Cargo.toml`, `log.rs` | Keep fff behind `FileIndex` trait; **audit signal-handler feature** before adoption | ADR-0010; new risk N1 |
| Editing-traces corpus exists for rope/OT benchmarks — `web-research.md` §1.6 | Use as the buffer/typing workload in `benchmarks/` | `100 §4 Fixtures` (present) |

---

## 4. Decision matrix

Scores 1–5 (5 = best). "Perf" = ability to meet the §100 budgets; "Simp" = implementation and operational simplicity; "Risk" = schedule + correctness risk (5 = low risk); "Eco" = ecosystem leverage.

### D1 — Editor substrate

| Option | Perf | Simp | Risk | Eco | Notes |
|---|---:|---:|---:|---:|---|
| **A. Built-in `nsh/base` Editor (ADR-0001)** | 4 | 5 | 4 | 3 | Rope, IME, a11y-label, LSP events, snippets, fold ranges all exist [verified]. Gaps: no delta event, no composition event, a11y thin. |
| B. Own rope editor as nshm | 3 | 1 | 2 | 2 | Months of IME/a11y work; contradicts "no second text engine". |
| C. `nativeComponent` per platform | 3 | 1 | 2 | 3 | 3–5 platform codebases; packaging split. |
| D. Canvas/TSX rows | 1 | 2 | 1 | 1 | No hit-testing/IME model; rejected by research C. |

**Recommend A. Holds.** Revisit trigger: S4 shows keystroke p95 > 16 ms at 10k lines *after* the delta-event patch, **or** IME fails on two desktop platforms in S1/S2. Fallback order stays upstream-fix → Rust-authored nshm Editor → native component.

### D2 — Delta contract

| Option | Perf | Simp | Risk | Eco | Notes |
|---|---:|---:|---:|---:|---|
| **A. Upstream `onChange({value, edits})` emitting existing `Change`s** | 5 | 4 | 4 | 5 | Editor already computes them; UTF-16 conversion exists (`hooks::utf16_offset`). Patch is small; benefits every NSH app. |
| B. imara-diff in `scode-doc` per keystroke (current ADR-0002 default) | 2 | 2 | 3 | 2 | O(n) per key at 10 MB; engine-thread cost; extra crate. |
| C. Mirror-on-idle + LSP full sync | 2 | 4 | 3 | 2 | Correct but coarse; LSP payloads ×15.9 on full sync (B §3.2). |
| D. Fork the Editor to add the event | 3 | 1 | 2 | 1 | Only if upstream is unresponsive for one milestone. |

**Recommend A first, B as the interim**, flipping ADR-0002's order. Revisit trigger: upstream issue gets no response within M1 → fork-lite (vendor `nsh-base` with a one-function patch; Apache-2.0 permits).

### D3 — File index

| Option | Perf | Simp | Risk | Eco | Notes |
|---|---:|---:|---:|---:|
| **A. `fff-search` behind `FileIndex` trait (ADR-0010)** | 5 | 3 | 3 | 4 | LMDB/heed native dep, 0.x API, SIGSEGV handler, git2 default feature; all must be feature-audited. Proven in opencode/nushell. |
| B. `ignore` + `grep-searcher` own index | 3 | 4 | 4 | 3 | More code; no frecency; fewer native deps. |
| C. ripgrep subprocess (VS Code/RSCode model) | 4 | 4 | 4 | 5 | Process per search; simplest; no warm index for quick open. |

**Recommend A with a hard audit gate at M1** (cargo features: disable `libgit2` unless needed, confirm the SIGSEGV handler can be compiled out or is benign, measure RSS at 100k files). Fallback B+C is already named. Revisit trigger: fff memory > 80 MB at 200k files, or handler/feature audit fails.

### D4 — Extension runtime

| Option | Perf | Simp | Risk | Eco | Notes |
|---|---:|---:|---:|---:|
| **A. Declarative (E0) now + WASM component/WASI p2 at M4 (ADR-0005)** | 4 | 3 | 3 | 2 | Zed-precedent; no measured cold-start numbers yet. |
| B. `.nshpkg` TSX panels via NSH registry stubs (E3) | 3 | 4 | 3 | 3 | Already supported by NSH: signed, sandboxed (256 MB / 2 s per call), host grants. Cheapest *UI* extension path. |
| C. Bun/Node host with VS Code API (E2) | 2 | 1 | 2 | 5 | Second product; ~78–113 MiB host; full trust. |
| D. QuickJS in-process, no sandbox | 3 | 3 | 1 | 2 | One busy extension blocks the engine thread; rejected. |

**Recommend A for logic extensions, and promote B from "P2" to the **M4 UI-slot prototype** because NSH already provides signing, limits and grants for it. Do not start E2 before the M5 report. Revisit trigger: S8 measures WASM cached instantiate+first-call > 50 ms **proposed** budget → precompile/AOT cache or lean on B.

### D5 — Desktop backend

| Option | Perf | Simp | Risk | Eco | Notes |
|---|---:|---:|---:|---|
| **A. Native NSH hosts: AppKit → GTK 4 → Win32 (ADR-0009)** | 4 | 3 | 4 | 4 | Platform text/IME/a11y; three menu/dialog paths. |
| B. GPUI backend as primary | 4 | 4 | 2 | 3 | One renderer, but no blur/blend, approximated canvas text, AccessKit gaps, Vulkan on Linux. Editor is a GPUI-Kit port so parity is plausible. |
| C. Web target | 1 | 3 | 2 | 2 | Weakest line-breaking; test/demo only. |

**Recommend A. Holds.** Keep the GPUI spike at M1 but time-box it to one agent-day; its only decision value is "do we need it for Wayland". Revisit trigger: GTK 4.14 + Wayland IME fails S1 on both Debian 13 and Ubuntu 24.04.

---

## 5. Top 10 open questions

| # | Question | Why it matters | Owner role | Resolving test | Deadline | If unresolved |
|---|---|---|---|---|---|---|
| Q1 | Will NSH upstream accept `onChange({value, edits})` (emit existing `Change`s) and a composition event? | Decides whether `scode-doc` diffing is temporary or permanent; affects LSP sync fidelity at 10 MB+ | lead + NSH liaison | Issue filed with a sketch PR; merged or rejected in writing | M1 week 2 | Keep diff fallback; raise thresholds; plan fork-lite at M2 |
| Q2 | What is the real keystroke→paint p95 at 10k/100k/200k lines with the built-in Editor on AppKit and GTK? (UNKNOWN — nsh-base `bench.rs` timings never read) | Gates ADR-0001; the whole perf contract | perf owner | S4: `nsh test --trace --fps`, `workCounts()` per keystroke, 200k benches from a checkout | M1 end | ADR-0001 reopened; fork or native component evaluation |
| Q3 | Does `EditorRef.value()` copy the whole string, and at what cost at 10/50 MB? | Save path and LSP full sync depend on it | perf owner | Micro-bench in `scode-native` around `value()` at 1/10/50 MB | M1 | Use uncontrolled + pull less often; accept coarse save ack |
| Q4 | Can fff's SIGSEGV handler and `libgit2` default feature be disabled? Is `fff-search` on crates.io or git-only? | Process-wide signal disposition in a single-process app (ADR-0006); supply-chain review | workspace owner | Build `fff-search` with `--no-default-features --features ripgrep`; grep the binary for the handler; check registry | M1 week 1 | Fall back to `IgnoreIndex` + `grep-searcher` (ADR-0010 fallback) |
| Q5 | Does `DockArea` restore layouts reliably across platforms and restarts? | Shell persistence (F-01, F-77) | UI owner | S5 round-trip per platform | M2 | Ship simple `ResizablePanelGroup` split without persistence |
| Q6 | Which diagnostics debounce is right (50 vs 150 ms) and does the Editor's diagnostics-prop diff by id or by value? | Flicker vs latency; 5k-diagnostics budget | LSP owner | Mock server publishing 5k diagnostics at 10 Hz; measure decorations build + frame | M2 | Default 100 ms; revisit with numbers |
| Q7 | What are Wasmtime component cold/cached instantiate and per-call costs on target machines? (UNKNOWN — no primary data) | Extension budgets (070 §8) are ungrounded | ext owner | S8 micro-bench: compile cold, compile cached, instantiate, first call, 1 KiB call | M4 start | Mark budgets "proposed" in PRD; delay E1 default to M5 |
| Q8 | Update policy: opt-in, opt-out, or off by default? | Privacy stance vs user safety; socket audit acceptance | lead | Decision recorded in 110 §7; test = socket audit with each default | Before M3 | Ship **off by default** (matches G7, `010:179`) |
| Q9 | Is Windows truly P1/M5 while README §6 lists it in MVP? | Staffing and CI matrix | lead | One-line edit in README §6 | Next edit pass | Scope doc wins (P1) |
| Q10 | Does the GPUI backend buy anything for Wayland, and does the Editor behave identically there? | Decides whether to carry two Linux renderers | platform owner | S1 GPUI run on Linux with Vulkan; type/IME/fold checklist | M1 (1 agent-day) | Native GTK only; GPUI dropped |

---

## 6. Missing or thin sections

| Gap | Why an implementation team needs it | Proposed home |
|---|---|---|
| **Keybinding model internals** | 020 lists defaults but not: `when` contexts, chord handling, how Editor-internal bindings coexist with app bindings (`overFocused`), platform `mod` mapping, conflict detection algorithm | New `020 §5.1` "Binding resolution" + `keymap.ts` contract in `080` |
| **Accessibility detail** | Only F-35 and a screen-reader smoke exist. Missing: roles per region, live-region policy for diagnostics/status, focus announcement text, high-contrast token set, a11y test assertions in headless | `020 §6` expansion + `120 §5` a11y assertions; upstream asks in `040 §3` G3 |
| **Release engineering** | 030 §11 names LTO/linkers; nothing on: signing keys custody, notarization pipeline, `nsh update-manifest` flow, release channels, rollback, SBOM | New `docs/prd/140-release.md` or `110 §7` expansion |
| **Crash reporting** | 030 §10 has a panic hook + `crash-*.json`; nothing on: symbolication, `nsh symbolicate`, what the recovery sheet shows, how a user submits a report offline | `030 §10` + `020 §10` "Crash" |
| **i18n / l10n** | `010 §9` says "UI strings externalized" and nothing else: no string table format, no pluralisation, no locale source, no pseudo-locale test | `020` new §15 or `080 §4` |
| **Logging/trace schema** | `tracing` spans named, but no event vocabulary for the perf harness to key on (`keystroke`, `frame`, `didChange`) | `100 §4` "Harness" |
| **Settings schema list** | "30 common settings" is named twice; the list does not exist | `090 §9` appendix |
| **LSP recipe format** | 060 §8 names three recipes; no TOML/JSON schema, no discovery paths, no "not installed" UX copy | `060 §8` appendix |
| **Data migration / schema versions** | ADR-0008 says "schema-versioned"; no version numbers, no migration runner design | `030 §9` |
| **Threading of `scode-lsp` vs engine thread** | 030 says tokio (2 workers) but not how a tokio task posts into the NSH engine (signals via `cx`? callbacks?) — the single most likely integration bug | `080 §4` + `research/nsh-integration.md` §3.1 (callbacks/`Signal` rules) |
| **fff-analysis.md** | Referenced, missing | `research/fff-analysis.md` |

---

## 7. M1 execution plan (8 tasks, 4–6 agent-weeks)

Ordered by dependency. "Cut" column says what goes if only 3 weeks.

| # | Task | Scope | Files / crates | Acceptance test | Demo contribution (D1) | Depends on | Cut at 3 weeks |
|---|---|---|---|---|---|---|---|
| 1 | **Scaffold + CI skeleton** | `nsh init --template mixed`; Cargo workspace with `scode-proto`; `nsh.json`, `nsh.lock`, `tsconfig.json`; `.github/workflows` running `cargo test`, `nsh test`, `tools/tla/run.sh` | `nsh.json`, `App.tsx`, `crates/scode-proto/`, `ext/scode-native/` | `nsh run --target linux` opens an empty window; `nsh check` generates `.nsh/types/scode-native.d.ts` (closes R8) | Launches | — | Keep |
| 2 | **Upstream issues + patch sketch** | File the two NSH issues with repros: `onChange({value, edits})` reusing `Change`s; composition event from `composition_rev`. Prepare a sketch PR against `nsh-base` | upstream repo (link recorded in ADR-0002) | Issues exist with repro apps; response logged in ADR-0002 | — | 1 | Defer patch, keep issues |
| 3 | **`scode-doc` + `DocSync` TLA** | `ShadowDoc::{observe, delta, resync}` over whole-text `onChange` (interim); UTF-16↔UTF-8↔line/col module; fix `DocSync.tla` invariant (correction 35); property tests named after actions | `crates/scode-doc/`, `specs/tla/DocSync.*` | TLC green; `delta_props`, `observe_props` pass; diff ≤ 5 ms at 1 MB in Divan | — | 1 | Keep (riskiest correctness boundary) |
| 4 | **Editor vertical slice** | `<Editor defaultValue>` in a tab; open file from disk; type/select/undo/find; save via `ref.value()` + atomic write; reload on external change (clean only) | `src/editor/EditorTab.tsx`, `crates/scode-workspace/` (fs, save, watcher) | Headless `nsh test`: type → save → reopen preserves bytes; kill -9 during save leaves original intact | Open → type → undo → save → reopen | 1, 3 | Drop external-change reload |
| 5 | **Perf harness v0** | `scode-bench` binary + `hyperfine` startup; 10k-line fixture; keystroke/frame trace via `nsh test --trace --fps`; `workCounts()` assertions; run nsh-base 200k benches from a checkout; record S4 numbers | `crates/scode-bench/`, `benchmarks/scripts/*`, `benchmarks/results/` | Results JSON committed for linux; keystroke p95 at 10k lines recorded (number UNKNOWN today) | Stopwatch numbers for D1 | 1, 4 | Keep (it is the gate) |
| 6 | **Rust language pack + highlighter** | `scode-syntax` implements `EditorHighlighter` for Rust via `tree-sitter-rust`; tokens from `highlights.scm`; `register_language`/`register_highlighter` in `registry.setup` | `crates/scode-syntax/`, `crates/scode-languages/packs/rust/` | Golden token-class test; incremental == full parse after 100 edits; honours a 4 ms budget | Syntax colours | 1 | Use built-in syntect Rust instead; ship pack at M2 |
| 7 | **LSP diagnostics round-trip** | `scode-lsp` transport (Content-Length framing), supervisor, `didOpen/didChange(full text)/didClose`; diagnostics → `diagnostics` prop; workspace-trust gate | `crates/scode-lsp/`, `src/lsp/`, `ext/scode-native/src/lsp.rs` | Mock server publishes diagnostics → squiggles visible headless; rust-analyzer on fixture ≤ 3 s to first diagnostics | Diagnostics on screen | 3, 4 | Keep diagnostics only (no completion) |
| 8 | **Shell minimum + S1/S4 spike log** | Window, one tab strip, explorer (List, lazy), status bar, command palette (fuzzy over commands), quick open over `FilePicker` **only if** task-4 audit of fff passes; otherwise `ignore` walker; S1 platform checklist + S4 numbers written to `benchmarks/results/` | `src/workbench/*`, `src/palette/*`, `src/explorer/*`, `crates/scode-index/` | D1 script < 60 s on linux; S1 checklist recorded for linux (macOS if a machine is available) | Full D1 | 4, 5, 7 | Cut quick open to a flat list; cut palette to top-20 commands |

**If only 3 weeks:** keep 1, 3, 4, 5, 7 (diagnostics only); replace 6 with the Editor's built-in syntect highlighting; reduce 8 to window + tab + status bar. That still produces the D1 demo and the S4 numbers that decide ADR-0001. Defer 2's patch (keep the issues) and the fff integration.

---

## 8. Risk ranking (re-scored)

P = probability (L/M/H), I = impact (L/M/H). Changes from `README §13` / `130 §6` are explained.

| # | Risk | PRD score | My score | Reasoning |
|---|---|---|---|---|
| R1 | Editor has no delta event → LSP sync cost at scale | M/H | **L/H** | Editor already computes `Change`s internally [verified]; the ask is small. Impact unchanged. |
| R3 | Whole-value `onChange` boundary cost at 200k lines | M/H | **H/H** | Upgraded: `controller.rs:34,1605-1629` unconditionally allocates `st.buffer.text()` on every edit AND buffers up to `UNECHOED_LIMIT = 64` full copies in uncontrolled mode (~640 MB on a 10 MB file). This is a verified bug/blocker, not a hypothetical; requires the upstream patch in M1 task 2. |
| R2 | IME / a11y gaps on Linux/Windows | M/H | **M/H** | Unchanged; composition is rendered in-row but not signalled; a11y is label-only. Windows is M5 so the near-term exposure is GTK/IBus. |
| R6 | Scope creep toward VS Code parity | H/H | **H/H** | Unchanged; 96 feature rows with ~30 P0 is already a lot for a 4–6-week M1 + 6–8-week M2. |
| R9 | Agent-generated code drift | H/M | **H/M** | Unchanged; mitigated by TLA+ (but see spec defects 35–38 — specs that cannot fail do not mitigate anything until fixed). |
| R5 | LSP server instability | H/M | **H/M** | Unchanged; mock server in M1 is the right hedge. |
| R4 | Index memory at 100k+ files | M/M | **M/M** | Unchanged; plus the native-dep audit (Q4). |
| R10 | Perf CI noise | M/M | **M/M** | Unchanged; instruction-count gates are the right tiebreaker. |
| **N1** | **fff installs a process-wide SIGSEGV handler and links libgit2 by default** — `references/fff/crates/fff-core/src/log.rs:67-74`, `Cargo.toml` `default = ["ripgrep","libgit2"]` | absent | **M/M** | In a single-process app (ADR-0006) a third-party signal handler can mask our crash reporting (`030 §10`) and `libgit2` adds a vendored C build. Resolving test: Q4. |
| **N2** | **TLA+ specs are vacuous in the properties that matter** (`SendOnlyWhenSynced`, `NoSilentOverwrite`, duplicate `ExtRpc` invariants, unmodelled `Respond`) | absent | **H/M** | "Specs written before code" is a core discipline; if the invariants are tautologies the discipline is theatre. Fix is a 30-minute edit per spec plus the mutation check `120 §3` already requires. |
| **N3** | **tokio ↔ NSH engine-thread posting bug** | absent | **M/H** | `scode-lsp` runs on tokio; results must reach TSX through `Signal`/callbacks one JS turn later. Nothing in the PRD specifies the hand-off; it is the most likely source of "stale diagnostics painted" bugs. Resolving test: task 7's stale-id test. |
| **N4** | **Missing `fff-analysis.md` and unverified TLC runs** | absent | **L/L** | Documentation honesty; both fixable in the next edit pass. |

---

## Appendix — verification log

Read in full this session: `research/briefs/S-synthesis.md`, `research/README.md`, `research/reference-mining.md`, `research/web-research.md`, `research/nsh-integration.md`, `docs/README.md`, `docs/project-structure.md`, all `docs/prd/*.md`, all `docs/adr/*.md`, `specs/tla/README.md`, all four `specs/tla/*.tla` and `*.cfg`, `specs/tla/run.sh`, `tools/tla/run.sh`, `benchmarks/README.md`, `references/fff/Cargo.toml`, `references/fff/crates/{fff-core,fff-grep}/Cargo.toml`, `nsh-base-0.9.0/Cargo.toml`, and targeted slices of `nsh-base-0.9.0/src/editor/{mod,controller,highlight,highlighter,completion,snippet}.rs`.

Not read (**UNKNOWN**): `research/fff-analysis.md` (absent), nsh-base `bench.rs` timings, `tla2tools` run output, crates.io status of `fff-search`, Zed Apache-2.0 crate list, any macOS machine.
