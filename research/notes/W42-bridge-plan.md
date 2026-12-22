# W42 — `w42-bridge-plan`: the `ext/scode-native` implementation plan (design only, no code)

| | |
|---|---|
| Status | DONE (plan; every file:line read at HEAD `8485f48` unless marked **assumed**) |
| Owner | w42-bridge-plan agent (orchestrator t5g) |
| Last updated | 2026-12-16 |
| Depends on | `research/notes/w29-bind.md`, `w29-uiready.md` (+ `research/probes/w29-uiready/contract/*`), `research/probes/w29-bind/spike/**`, `w31-fix-app.md`, `w32-gaps-files.md`, ADR-0013, `docs/project-structure.md` §5, PRD 030 §2/§5/§7, 080 §3–§4/§10, `references/nsh` `d972f1e` (`website/docs/rust.md`, `nshm.md`, `docs/dev/rust-classes.md`, `components.md`, `editor.md`), fork `scode/shared-document` (W41, uncommitted) |

**Shape.** One `#[class] ScodeApp` whose instance holds `Arc<App>` (`App: Send + Sync` by field types — `state`/`hub`/`recipes` already move into tokio tasks, features.rs:966-970; derived, not compiled). It replaces the spike's `static APP` (spike `native/src/lib.rs:13`) and PRD §5's stateless modules: a `#[module]` fn cannot reach an instance and 080 §4 bans global singletons. One `#[class] impl` in `lib.rs` holds one-line delegations to `pub(crate) fn`s in the domain files (verify nsh-macros accepts several `#[class] impl` blocks before splitting per file). Files: `lib.rs` (native_module, class, lifetime, panic guard), `dto.rs` (every mirror + path codec — the wire format in one home, w29-bind §3), `workspace.rs`, `editors.rs`, `lsp.rs`, `search.rs`, `index.rs` (events), `settings.rs` (W32b). `#[native_module("scode-native")]` = `registry.class::<ScodeApp>().setup(|| { languages::register_all(); register_highlighter(..) })` (project-structure §5; `Registry::setup` component.rs:1485 runs before the first op).

**Call classes (nsh rules, verified).** **S** = `&self fn`: value inside the JS call (rust-classes.md:155) — only calls measured < 1 ms. **E** = `async fn` *without* `blocking`: a Promise whose body runs on the engine thread at the next core run, ordered after the turn's UI ops (components.md:581 "async members are ops") — the class-member form of a `#[module]` `ModuleCx` op (components.md:527), used only for edits that must land in `EditorDocument` in editor order. **A** = `async fn` + `blocking(..)`: a Promise, work on a runtime thread — every I/O and ≥ 1 ms call. **R** = Rust-only, not exported. Sync members throw `Result<T, JsError>`, async members reject (rust-classes.md:139).

## 1. Module map — all 81 public fns at HEAD (`crates/scode-app/src/`: L lib, T types, P project, F features, G gaps, Q poll, S search); TS names = camelCase

| fns (file:line) → `ScodeApp` method | Class | Measured (source) |
|---|---|---|
| `AppConfig::with_storage_root` L:94, `with_recipes` L:102, `with_fs` L:108 | R | cannot cross (uiready app. B); `init(opts)` builds it |
| `App::new` L:146 → `new(opts)` stores opts; `init()` | A | 22.6–32.7 ms once (bind §1) |
| `ProjectHandle::new/as_u64` T:30/35, `DocHandle::new/as_u64` T:48/53 | R | handles are `number`s |
| `FindQuery::literal/regex` T:368/378 | R | input is `FindQueryDto` |
| `PendingRequest::{id,doc,revision}` T:613-623, `try_result` T:649, `wait` T:667 | R | never crosses; the bridge awaits `wait` inside `blocking` |
| `open_project` P:378 → `openProject(root, trust)` | A | 11.5 ms @41 files (uiready §1); 4.2–23.2 ms (bind §1) |
| `close_project` P:795, `delete_project` P:893 | A | 6.7–17 ms + ≤ 3 s server stop (P:876) |
| `trust` P:921, `revoke_trust` P:1005 | A | 2.1–4.0 / 32–86 ms + ≤ 2 s per client (L:213-217) |
| `capabilities` P:1066, `trust_state` G:865, `recent_projects` G:856 | S | 33 µs (uiready §1) / 195 µs / 0.5 µs (w32 G11, G10) |
| `new_file` P:1083, `create_folder` P:1114, `rename_file` P:1133, `delete_file` P:1336 | A | 5.5 / 0.11 / 0.04 (+willRename ≤ 3 s, P:1176) / 0.07 ms (bind §2) |
| `open_document` P:1405, `open_document_with` G:770 | A | 4–9 ms small, 73 ms @10k lines (bind §2 refuted sync; uiready §1) |
| `close_document` P:1411 | A | Discard arm 0.002 ms; the SaveAll arm writes (one export) |
| `document_edited` P:1443 | A interim → **removed** | 80.6 µs @10k after W31 (w31:16); §3 item 6 |
| `apply_edits` P:1477 | E | 46.7 µs @10k single, 1.9 ms batch 99 (w31:16); 1.07 ms @248 KB (bind §1) |
| `save_document` P:1491, `save_document_allow_lossy` P:1502, `save_all` P:1514 | A | 9–16 ms (bind §1; uiready §1) |
| `reload_document` P:1546, `revert_document` P:1575, `resolve_conflict` P:1582 | A | reload 82 ms @10k; KeepMine 0.002 ms (I/O arm decides) |
| `document` P:1599, `documents` P:1608, `undo_boundary` P:1624 | S | 0.1–0.2 µs (uiready §1) |
| `document_text` P:1616 | A | 12 µs copy @248 KB (bind §2) but a full-text crossing: explicit fallback only (§3) |
| `highlight` F:777 → `highlight(doc, range, budgetMs)` | S | 10 µs viewport steady, 15.7 ms first parse after an edit @10k (uiready §1); production path = Rust `EditorHighlighter` adapter on the job thread (§3 item 3) |
| `folds` F:804, `folds_in` F:830 | A | cold 3.0 ms @1k / 26.6 ms @10k; cache hit < 1 ms (w31:21; bind §1) |
| `bracket_at` F:842 | S | 0.1 µs steady (uiready §1); the first syntax query after an edit reparses (7.8 ms @1k) — rides whichever runs first |
| `has_diagnostics` F:865, `diagnostics` F:887, `lsp_status` F:1742, `cancel` F:1729 | S | 13 / 27 / 13 µs (uiready §1) / hub map lookup |
| `completion` F:955, `hover` F:1016, `definition` F:1077, `references` F:1138, `code_actions` F:1446 | A | err-path 0.013 ms; server RTT unmeasured headless (bind §2) |
| `rename_symbol` F:1200, `format_document` F:1320, `apply_code_action` F:1587 | A | mutating; plans may write closed files (F:472) |
| `list_dir` G:185 | A | ≤ 20 ms root of a 100k tree, 532 ms flat 100k (w32 G1) |
| `utf16_to_byte` G:254, `byte_to_utf16` G:271, `byte_to_line_col` G:288, `line_col_to_utf16` G:305 | S | 235–296 µs @10k (w32 G2) |
| `save_as` G:348, `reopen_with_encoding` G:486, `disk_text` G:648, `restore_backup` G:671, `discard_backup` G:744 | A | I/O; disk_text 992 µs @10k (w32 G3/G4/G6/G7) |
| `set_eol` G:570 | E | 736 µs no-op @10k, O(n) scan (w32 G5) |
| `set_tab_state` G:783, `tab_state` G:803, `set_window_layout` G:812, `window_layout` G:842 | S | 1.0 / 0.8 µs (w32 G9); the 500 ms session write runs in `poll_events` (Q:695), not the setter |
| `shutdown` G:892 → `shutdown(timeoutMs)` consumes the instance | A | bounded by the timeout; `servers_stopped`/`killed` |
| `poll_events` Q:610 → `pollEvents()` (timeout fixed at 0, bind B1) + bridge-only `waitEvents(timeoutMs)` | S / A | 32.7 µs at 0 (w31:19); timeout > 0 blocks its caller by construction (Q:603-608) |
| `find_in_document` S:175 | A | 0.13 ms small / 2.7 ms @10 MB (bind §1; w31:17) |
| `replace_in_document` S:184 | E | One 0.20 ms, All 7.9 ms @10k (bind §2; uiready §1) |
| `search_workspace` S:257, `structural_search` S:332 | A | 18 ms @4 files / 77 ms (bind §1-2); batch-only at HEAD |
| `quick_open` S:373 | A | 67 µs @41 files (uiready §1) but 9.7–13.0 ms @100k (w31:30) → not sync-safe |
| `palette` S:405 | S | 10 µs @200 cmds (uiready §1) |

67 exported (22 S, 3 E, 42 A; 14 R) + bridge-only `init`, `waitEvents`, `cancelSearch` and the W32b four (§7).

## 2. DTO mirror table (`dto.rs`; rules: w29-bind §3, w29-uiready §2 + appendix B R1–R11)

| Rule (source) | Applied to |
|---|---|
| Paths = percent-encoded `String` of the OS bytes, decoded on input (R8; bind §3: `to_string_lossy` is LOSSY on Linux) | every `PathBuf`: `DocumentInfo.path`, `SaveReport.path`, `CloseReport` ×5, `RenameReport.from/to/files_edited`, `DirEntry.path` (`name` stays the core's lossy String, T:157), `RecentProject.root`, `TrustState.parent`, `FileMatch`/`StructuralMatch`/`PathMatch.path`, every `AppEvent` path |
| Newtypes → `number` (R6; uiready precision table: sequential counters safe ≤ 2^53, no TS arithmetic) | `DocHandle`, `ProjectHandle`, `RequestId`, `Revision`, `DocId`; `SaveReport.hash` → `hashHex: String`, display-only; `LanguageId` → pack-name String (w32 G9) |
| Tagged objects `#[prop(tag = "kind")]`, unit + named-field variants only (R6) | `CompletedResultDto` ×8: `completion{items}`, `hover{hover}`, `definition`/`references{locations}`, `rename{report}`, `format{edits}`, `codeActions{actions}`, `error{error}` — replaces the spike's lossy `resultKind` (spike lib.rs:809/879); `ApplyCodeActionDto` ×3; `ReplaceScopeDto` ×2; `TrustStateDto` (`"undecided"` / `"untrusted"` / `{kind:"trusted", parent}`); `EventDto` ×12 (§4) |
| Tuples → named DTOs (R6) | `bracket_at` → `{open, close} \| null`; `palette` → `{index, score}[]`; `SaveAllReport.failed` → `{path, message}[]`; `RenameReport.open_edits` → `{doc, edits}[]`; `StructuralMatch.captures` → `{name, range}[]` |
| `u8` → `u32`; `Box<str>`/`Arc<str>` → `String`; `SmallVec` → `Vec`; `usize` → `number` (R1, R8) | `DiagnosticOut.severity` (lsp features.rs:74); `TextEdit.new_text`, `FindMatch.matched_text`, `DiagnosticOut` ×3, `CompletionItemOut` ×4, `HoverOut`, `LocationOut.uri`, `CommandOut` ×2, `ServerStatus` ×2, `FileMatch.line_text`, `StructuralMatch` ×2 |
| `Duration` → `…Ms: number` (R8) | `SearchReport.elapsed` → `elapsedMs`; params `budgetMs`, `timeoutMs`, `requestTimeoutMs` |
| `PropEnum` string unions (R7 camelCase; `#[prop(rename = "E_IO")]` yields the exact `E_*` names, nsh-macros lib.rs:1007-1011) | `TrustDecision`, `DirtyPolicy`, `EditOrigin`, `ConflictResolution`, `FindCase`, `Encoding`, `Eol`, `ConflictView`, `TokenKind`, `ServerState`, `MatchSource`, `SearchCase`, `EngineId`, `ErrorCodeDto` |
| `#[derive(JsObject)]` named structs in camelCase; `Option` fields `#[prop(skip_none)]` (R3, R10; rust-classes.md:219); `f32` → `number` (R1) | `ByteRangeDto`/`Utf16RangeDto`/`LineColDto{line, columnUtf16}`/`LineColRangeDto`/`TextEditDto` (UTF-16) vs `EditorTokenDto`/`TokenBatchDto{tokens, complete, nextFrom}` (bytes, R11 — distinct names, never positions); `FindQueryDto`, `TextQueryDto`, `CapabilitiesDto`, `ListOptsDto`, `OpenOptsDto`, `TabStateDto` (`scrollTop`), `DocumentInfoDto` (+`binary`, `tabState`), `SaveReportDto`, `SaveAllReportDto`, `RenameReportDto`, `CloseReportDto`, `DirEntryDto` (`modifiedMs`), `RecentProjectDto`, `ShutdownReportDto`, `DiagnosticDto`, `CompletionItemDto`, `HoverDto`, `LocationDto`, `CommandDto`, `CodeActionDto{title, kind?, hasEdit, hasCommand}` (`ApplyPlan` ops private, lsp features.rs:691), `ServerStatusDto`, `SearchReportDto`, `FileMatchDto`, `StructuralMatchDto`, `PathMatchDto`, `ScodeErrorDto{code, message, detail?, retryable, source?}` |
| Not crossable → bridge argument adapters (bind B6) | `StructuralQuery` ← `{language, ruleYaml?}` via `RuleSpec::from_yaml` (structural.rs:240); `CancelToken` (cancel.rs:32) ← bridge map `searchId → CancelToken` + `cancelSearch(id)`; `CommandOut.arguments: Vec<serde_json::Value>` → nsh `JsonValue` (`unknown`; documented exception, lsp features.rs:288); `PendingRequest`, `ApplyPlan`, `AppConfig`, `Recipes`, `FileSystem` never |

## 3. Document path under ADR-0013

1. **Prerequisite in scode-proto (not at HEAD — `grep DocumentSource\|EditBatch crates/` hits only ADR-0013):** `EditBatch { document_id: u64, base_revision, new_revision, changes: [{ start_byte, end_byte_exclusive, inserted_utf8 }] }` (ADR-0013 Decision 1; fork `nsh-base/src/editor/buffer.rs:73`, W41 uncommitted) and `trait DocumentSource: Send + Sync { revision; len_bytes; len_utf16; snapshot(); utf16↔byte and line_col lookups; subscribe(Box<dyn Fn(&EditBatch) + Send>); edit(&[ByteEdit]); resync(text) }`; `ShadowDoc` implements it, so headless D1 (`tests/app.rs:161-354`) is unchanged.
2. **scode-app (core work, not the bridge's):** `DocEntry.shadow: ShadowDoc` (state.rs:131) → `Arc<dyn DocumentSource>`; the ingest half of `document_edited` (P:1443-1474: `syntax.edited`, `file_state.type_edit`, `lsp_forward_delta`) becomes the subscriber body fed by batches instead of a whole-value diff; `apply_edits_locked` (P:309) → `source.edit`; `shadow.resync` (G:534, G:715) → `source.resync`; the `pending` gate and its `E_CONFLICT` (P:229-231, G:171, F:338) disappear — one rope, no lag.
3. **Bridge `editors.rs`:** `EditorDocumentSource` implements the trait over the fork's `EditorDocument`: snapshot = revisioned rope snapshot (no flatten), `subscribe` = the native-consumer registry, `edit` = `EditorDocument::edit`, `resync` = one whole-range external, non-undoable batch (**assumed**; the W41 note is absent at HEAD). Built per mounted Editor and handed to `openDocument(.., { document })`. The TSX `<Editor>` ↔ `EditorDocument` binding (mount-time document, W41 items 2–3) is **open dependency #1**. The `EditorHighlighter` adapter (`highlighter.rs:35`, `Send`, runs on the job thread) calls `App::highlight` directly, so tokens never cross JS; `register_highlighter` (languages.rs:207) in `Registry::setup`.
4. **Threading:** batches are published on the engine thread (the engine routes input through `Core::component_event`, brief "How an ordinary keystroke…"), so the subscriber runs there and must stay ≤ 2 ms (030 §5). `source.edit` is called from E-class members (engine thread) **and** from tokio tasks (`rename_symbol`/`format_document` apply inside the task, F:1246/1372) and `blocking` workers (`apply_code_action`, F:1703): W41 must make `EditorDocument::edit` callable off the engine thread (rope under the document lock, view refresh posted to the engine) — otherwise the core returns the edits and the bridge applies them through the E-class `applyEdits`, the batch's `new_revision` being the recognition tag (the batch-level form of `ShadowDoc::observe`'s "recognised programmatic echo", P:1441-1442).
5. **Frame loop:** `for(;;) { push(pollEvents()); if (idle) push(await waitEvents(cap)) }` — `waitEvents` = `blocking(|| poll_events(cap))`, woken by `hub.push`/`notify_poll` (T:738; Q:902); watcher, index-scan and LSP-store sources have no wake hook (Q:603-608), so they arrive at the next wake or the deadline. `cap` = 16 ms while an LSP request is pending or `IndexReady.complete=false`, else 500 ms (W31 A-O4: 1 voluntary switch per 500 ms timed-out poll, 0 while blocked). One in-flight `waitEvents`; sync exports keep working while it awaits.
6. **What changes for the W29 spike's `document_edited` flow:** the spike mounted no Editor (`applyEdits` moved only the mirror, spike `App.tsx:53`), and the W29 lifecycle rule (uiready §4 "echo": `onChange` → `document_edited(doc, value)`; programmatic edits → `ref.edit()`; lag → `E_CONFLICT` "editor value is ahead of the mirror") is replaced by: no `value` prop, no `onChange` echo, no `documentEdited` export; `applyEdits`/`replaceInDocument`/`setEol`/`applyCodeAction`/rename/format edits reach the Editor through `EditorDocument::edit` inside the core call (the returned `Vec<TextEdit>` stays in the DTO for audit and undo grouping, never pushed back); `DocumentReloaded` (G:561, G:738) no longer remounts the Editor (040 §9: `setValue` is undoable) — same document, cursor by line/col; `documentText` is an explicit full read (like `EditorRef.value()`), never a per-revision path. Interim until items 1–2 land: `documentEdited(doc, text)` as an A export and `applyEdits` returning edits for `ref.edit()` (W29 rule), both deleted in the PR that lands the source.

## 4. Event contract → TSX signals (one `EventDto[]` per poll, in core order Q:610-895)

- One `pushBatch(events)` per poll result inside one `batch()`/frame (080 §4, §10.2); apply in array order; never a signal write per item.
- `indexReady{project, files, complete, engine}`: per project latest wins; the partial + complete pair may share one batch (W15 L1) and `complete=false` rows are usable. `sessionRestored{.., tabs, tabStates}` and `backupOffered{path, backup}`: once per open.
- **Diagnostics generation rule:** the core emits iff `last_diagnostics_generation != generation` (Q:865-868) and `trust()` resets it to 0 on re-trust (P:962, W31 U6); `generation` is per-client per-uri → compare by inequality, never `>`; identical republishes arrive with `changed=false` (T:482). Signal per `doc`: refresh decorations on every arrival (rendered ≤ 30 Hz, 080 §3.4 — latest wins within a frame), re-render the problems list only when `changed`; truth = `diagnostics(doc)`.
- `completed{request, doc, rev, result}`: never coalesced; settle the pending-map entry keyed by `request` **once** — the A-class Promise and the event deliver the same id (T:638-640 forgets the cancel entry either way); under §3 `format`/`rename.openEdits`/code-action edits need no Editor apply. `staleDropped`: dismiss the loading state, never paint. `completedOverflow`: warn once per batch.
- `lspStatus`: already diffed by the core (Q:835) → set per project. `conflict{doc, view}`: latest per doc. `documentReloaded{doc, rev}`: same handle. `fileChanged`: dedupe a repeated path within one batch (watcher debounces 75 ms; ≤ 256 events per project per poll, Q:775). `rescanNeeded`: per project.

## 5. Error mapping (`lib.rs::js_err`)

- `ScodeError{code, message, detail?, retryable, source_id}` (proto error.rs:160-174) → `JsError::Error(message).with_code(code.as_str()).with("retryable", retryable)` plus `with("detail", ..)`/`with("source", ..)` only when `Some` (system.rs:604-621; R9). TS: `Error & { code: ErrorCodeDto; retryable: boolean; detail?: string; source?: string }` — the generated `.d.ts` declares `code?: string` only (system.rs:553), so `retryable`/`detail`/`source` come from a scode-owned augmentation `src/types/scode-native.d.ts`.
- Sync members throw, async members reject; `completed{kind:"error"}` carries `ScodeErrorDto` (nothing is thrown from an event). `message` is developer text; the UI localises on `code` (11 `E_*`, 030 §7) and shows `detail` untranslated (020 §17; code → surface table in uiready §5).
- Every member body runs under `catch_unwind(AssertUnwindSafe(..))` → `E_INTERNAL "panic in <fn>"` (project-structure §5); nsh's own catch would otherwise throw a code-less `Error` (components.md:576). `Result<_, JsError>` everywhere, never `Result<_, String>` (the spike's `err_string`, spike lib.rs:25, drops `retryable`).

## 6. Tests

1. **`nsh test` D1 through the real bridge** (spike `App.test.tsx` + Rust-driven `tests/bridge.rs` with `scode_native::registry()`): the untrusted half of `tests/app.rs:161-354` — `openProject` → poll to `indexReady.complete` → `quickOpen("lib")` → `openDocument` → `highlight`/`folds`/`bracketAt` → `applyEdits` → `findInDocument` → `replaceInDocument` → `saveDocument` → `closeProject("discard")` → `sessionRestored` on reopen; root `tsconfig.json` extends `./.nsh/tsconfig.json` (w29-bind's first `nsh check` error). The trusted half (diagnostics + one feature + `rename_symbol` touching a closed file) needs the mock server: `scode-lsp/mock-server` as the bridge crate's dev-dependency and `init({ mockLspRecord })` selecting `AppConfig::with_recipes` — a test-only option; the stock runner needs ~9 GiB free (w29-bind Verdict) or the Rust-driven headless.
2. **First-connection smoke script** = w29-uiready §6 steps 1–8 as one `nsh test` file, one `test()` per step, asserting the event kinds and signal states of §4 (step 3 is `listDir`; step 4 is the §3 typing replay; step 5 is the highlighter adapter).
3. **Generated `.d.ts` type-check:** `nsh check` emits `.nsh/types/scode-native.d.ts`; `tests/types/contract.ts` calls all 67 methods with literal DTOs (excess or missing fields fail), `switch (e.kind)` over `EventDto` with a `never` exhaustiveness check, and the `ErrorCodeDto` literal union asserted against a `codes()` export.
4. **Typing-path measurement (ADR-0013 Consequences):** the `nsh test` perf job mounts an Editor on the W41 fixtures (`research/probes/w41-nsh/generate_fixtures.py`: 128 KiB/1 MiB/10 MiB × 64 B/1024 B/single line) and replays through the controller (insert/backspace at first/middle/last row, 1 MiB paste, newline, same-length replace, 1 000 cursors + one undo); asserts per accepted revision: 0 `JsValue` string bytes on the typing path (no `documentEdited` export exists), exactly 1 `EditBatch` with `inserted_utf8.len()` ≤ typed bytes, 0 snapshot full-text materialisations with no full-value consumer (labelled separately with accessibility), `pollEvents()` ≤ 33 µs per frame; reports p50/p95/p99 input→presented revision, CPU per 1 000 edits (`getrusage`), `workCounts()`.
5. **Sync gate:** every S row of §1 re-measured through the bridge (floor 0.2 µs, bind §5), p95 ≤ 1 ms at 10k lines and 100k files; `waitEvents` wakes ≤ 1 per event batch (W31 A-O4 method).

## 7. Ordered tasks (one branch/PR each)

| # | Task | Depends on |
|---|---|---|
| 0a | scode-proto: `EditBatch`, `EditChange`, `DocumentSource`; `ShadowDoc` impl; proto tests | ADR-0013 (accepted) |
| 0b | scode-app: `DocEntry` over `Arc<dyn DocumentSource>`; batch ingest; `pending` gate removed; D1 unchanged on `ShadowDoc` | 0a |
| 0c | W41: `EditorDocument` + native-consumer registry landed, `EditorDocument::edit` callable off the engine thread, `<Editor>` document binding; `tools/fetch-nsh.sh` pins the fork commit; W41 note | W41 brief (in flight) |
| 1 | Scaffold `ext/scode-native` (path deps, `nsh-core`/`nsh-base` at the pin, `nsh.json` `"dependencies": {"scode-native": {"path": "ext/scode-native"}}`, root `tsconfig.json`, `[profile.dev] debug=false` for nsh-* packages as in the spike `Cargo.toml`) | — |
| 2 | `dto.rs` (§2) + path codec + `js_err` (§5) + panic guard | 1 |
| 3 | Lifetime: `new`/`init`/`shutdown` (`Arc::try_unwrap`; `E_INTERNAL` after shutdown) + all S rows of §1 | 2 |
| 4 | `index.rs`: `pollEvents`, `waitEvents`, full `EventDto`/`CompletedResultDto` tree | 3 |
| 5 | `workspace.rs` (P/G A rows) and `lsp.rs` (A rows with `PendingRequest::wait` in `blocking`, `cancel`, status) on the HEAD mirror; interim `documentEdited` | 3 |
| 6 | `search.rs`: find/replace, workspace/structural, `quickOpen`, `palette`, `searchId` token map | 3 |
| 7 | `editors.rs`: `EditorDocumentSource`, converters, `EditorHighlighter` adapter + `Registry::setup`, E-class `applyEdits`/`setEol`/`replaceInDocument`; delete the interim `documentEdited` | 0a–c, 4, 5 |
| 8 | W32b once scode-app lands it: `settings()`/`updateSettings(patch)` (A; consumed by search excludes, `lsp.enabled`, EOL/tab defaults — uiready §7 #3), `restartLsp(project, serverId)` (A; progress via `lspStatus`), `searchWorkspaceStream(project, query, searchId)` (A → final `WorkspaceSearchDto`; batches as `EventDto::searchProgress{searchId, event}` from `SearchEvent`, search lib.rs:94, unused by `App` at HEAD) + `cancelSearch` | 4, 6 |
| 9 | Tests §6 (D1, smoke script, `.d.ts` contract, typing path, sync gate) | 7 (8 for its own rows) |

hc send t5g 'w42-bridge-plan: DONE 81 67 exported as 22 sync/3 engine-op/42 blocking-Promise methods of one #[class] ScodeApp; DocumentSource over EditorDocument replaces the document_edited echo; poll(0) per frame + waitEvents; full CompletedResult tree, E_* codes via with_code'


## Open items added by the deep pass (W67–W70)
- **Syntax input from the rope, never a `&str`**: the highlighter must feed tree-sitter through
  `Parser::parse_with` over `EditorText::rope()` chunks (PRD 050 §3; ADR-0013's zero-full-text line). The
  headless `scode_syntax::Document::reparse(&str)` copies the text into an `Arc<str>` per reparse
  (`reparse_shared` avoids it only when the caller already owns the handle). Add a chunked-input reparse to
  `scode-syntax` when the bridge is written; budget: 0 full-text creations per revision.
- **`edited()` stays record-only** (PRD 050 §3); the reparse runs in the highlight job — W70 made that reparse
  O(edit) on error documents (0.19 ms p50 on a 3.7k-line real file), so the job's slice budget is not at risk
  from the parser.
- **NSH 0.10 reactive deltas** (PR #6257, #6307): handler batching means a sync export inside a handler sees the
  batch's writes, but an async export issued mid-handler resolves after the batch — use `computed(async)` +
  `<Loading>` for continuation, never await-and-touch-DOM in a handler.
- **Settings layers** (W68): the UI's settings form binds to `EffectiveSettings` + `SettingOrigin` per key;
  `reset_setting(key)` and the `SettingsDiff` event are the reset/chip primitives.
- **Explorer** (W69): bind `list_dir_stream` (first page ≤ 100 ms cold / ≤ 20 ms warm on a flat 100k folder)
  and concatenate batches; dropping the stream cancels.
