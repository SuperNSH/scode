# w29-uiready — full DTO audit (appendix B of `research/notes/w29-uiready.md`)

| | |
|---|---|
| Status | verified (nsh rules read at the cited lines; wire JSON from `w29-uiready-probe dto`, all 26 round-trips OK) |
| Owner | w29-uiready agent (orchestrator t5g) |
| Last updated | 2026-12-15 |
| Depends on | `research/notes/w29-uiready.md` §2; nsh-core `references/nsh/crates/nsh-core/src/element/value.rs`, `system.rs`; nsh-macros `lib.rs` |

## nsh type-mapping rules (verified)

| # | Rule | Source |
|---|---|---|
| R1 | `bool`, `f32`/`f64`, `i16`/`i32`/`i64`/`u16`/`u32`/`u64`/`usize` → `number`; `to_js` is `as f64` ("Above 2^53 an integer is the nearest number JS has"); `from_js` demands a whole in-range number. **`u8`, `i8`, `isize` are not `JsValue`** ("`u8` is no `JsValue`"). | value.rs:418, :280-318, :846 |
| R2 | `String`/`SharedString` → `string` | value.rs:712, :729 |
| R3 | `Option<T>` → `T \| null`; in a `JsObject` struct an `Option` field is optional (absent = `None`) unless `skip_none` | value.rs:824; nsh-macros lib.rs:1999-2002 |
| R4 | `Vec<T>` → `T[]`; `Vec<u8>` → `Uint8Array` | value.rs:924, :848 |
| R5 | `SystemTime` → `Date` (ms); `BTreeMap<String,String>` → `Record<string,string>` | value.rs:896, :865 |
| R6 | `#[derive(JsObject)]`: struct needs **named fields** → camelCase object; enum needs `#[prop(tag = "…")]`, unit + named-field variants only (**tuple variants rejected**), no generics | nsh-macros lib.rs:2039, :2015, :2300, :2514, :2269 |
| R7 | `#[derive(PropEnum)]`: unit-variant enum → string union of **camelCase variant names** (so `ErrorCode` would become `eIO`…; send `code.as_str()` instead) | nsh-macros lib.rs:1007-1011; error.rs:15-59 |
| R8 | **No `JsValue` impl** for `PathBuf`, `char`, `Duration`, `Box<str>`, `Arc<str>`, `Box<T>`, `Arc<T>`, `HashMap`, `SmallVec`, `serde_json::Value`, tuples, arrays (grep of nsh-core + nsh-base: none); nsh's own `JsonValue` → `unknown` | value.rs:806; grep `JsValue for` |
| R9 | A sync `#[module]` fn returning `Result<T, E: Display>` throws `Error(e.to_string())`; `ScodeError` Display is `"{code}: {message}"` → the code survives only as a message prefix. Lossless: return `Result<T, nsh JsError>` built with `JsError::Error(msg).with_code(code)` → TS `Error & { code?: string }` | system.rs:805-809, :549-553, :621; error.rs:159 |
| R10 | Two wire shapes exist: serde JSON (config files) emits `"detail":null`, `"tab_size":null`; `JsObject` omits absent `Option` keys. The bridge is `JsValue`-direct (no JSON, rust.md) | `dto.log` rows `ScodeError(minimal)`, `EditorConfigPatch` |
| R11 | Offsets: `ByteRange`/`EditorToken`/`highlight`/`folds`/`bracket_at` are **bytes** (token.rs:187-189; features.rs:629/654/670); `TextEdit`/`FindMatch`/`FileMatch`/`LocationOut`/`DiagnosticOut`/`LineCol` are **UTF-16** (edit.rs:95-99, text.rs:706-710; 040 §5.4, ADR-0002). TSX offsets are UTF-16; `App` exposes no converter (ShadowDoc has `utf16_to_byte`/`byte_to_utf16`/`byte_to_line_col`, shadow.rs:114-120) | — |

## Every public type → JS shape → verdict (report only; exact change)

| Type (file:line) | JS shape per the rules | Crosses losslessly? | Exact change needed |
|---|---|---|---|
| **scode-proto** | | | |
| `DocId(pub u32)` id.rs:11; `Revision(pub u64)` :50; `RequestId(pub u64)` :101; `ByteOffset(pub u32)` position.rs:37; `Utf16Offset(pub u32)` :68 | tuple structs → R6 refuses `JsObject` | NO (shape) | flatten to `number` (`as_u32()`/`as_u64()`); `Revision`/`RequestId` lose precision above 2^53 (R1; `dto.log`: 2^53+1 → 9007199254740992): unreachable for sequential counters, but never do arithmetic in TS |
| `ByteRange` :97, `Utf16Range` :205, `LineCol` :317, `LineColByte` :337, `LineColRange` :355 | `{start, end}`, `{line, columnUtf16}`, `{line, columnByte}` | YES (R6) | keep byte vs UTF-16 variants distinct by NAME (`ByteRangeDto`/`Utf16RangeDto`), never by position (R11) |
| `EolKind` :443 | `"lf" \| "crlf" \| "cr" \| "mixed"` (R7 camelCase = `name()`) | YES | — |
| `TextEdit` edit.rs:92-100; `ByteEdit` :160-168 | `{startUtf16, endUtf16, newText: string}` | NO: `new_text: Arc<str>` (R8) | `new_text: String` in the DTO (clone at the boundary; the core keeps `Arc<str>`) |
| `EditList = SmallVec<[TextEdit;2]>` :288; `ByteEditList` :291 | array | NO (R8) | `Vec<TextEdit>` in the DTO |
| `ChangeOrigin` :227 | `"userTyping" \| "programmatic" \| "externalReload" \| "resync"` | YES | — |
| `DocDelta` :395-408 | `{doc: number, from: number, to: number, origin, edits: TextEdit[], fullLenUtf16}` | NO (newtype + SmallVec) | unwrap `DocId`/`Revision`, `Vec` |
| `ErrorCode` error.rs:15-59 | R7 would give `eIO`, `eNotFound`… but the PRD wire names are `E_IO`… (serde renames :17-48) | NO as PropEnum | DTO field `code: code.as_str()` (string union `"E_IO" \| …`, error.rs:71-87) |
| `ScodeError` :170-182 | `{code, message, detail?: string, retryable: boolean, source?: string}` | YES as a returned object; NO through a sync `Result` (R9) | bridge: `JsError::Error(message).with_code(code.as_str()).with("retryable", …).with("detail", …).with("source", …)`; or return `ScodeErrorDto` from async fns and reject with `JsError` from sync fns |
| `DocumentConfig` config.rs:51-67; `WorkspaceConfig` :218-228; patches :281-296, :343-353 | objects of `number` / `number \| null` | YES | JSON files emit `null` for unset patch keys (R10); `JsObject` omits them — the settings UI must accept both |
| `EditorConfig` :156-168 | `{tabSize, insertSpaces, softWrap, defaultEol}` | NO: `tab_size: u8` (R1) | widen the DTO field to `u32` |
| **scode-app `types.rs`** | | | |
| `ProjectHandle(pub u64)` :24; `DocHandle(pub u64)` :42 | `number` | NO (shape) | flatten; use as Map keys only (no arithmetic) |
| `TrustDecision` :59, `DirtyPolicy` :71, `EditOrigin` :83, `ConflictResolution` :98, `FindCase` :240 | string unions (`"useStored"`, `"saveAll"`, `"smartCase"`…) | YES | — |
| `DocumentInfo` :107-129 | `{handle, docId, project, path, revision, dirty, language?, encoding, eol, lossy, bom, consented, lenBytes, lenUtf16, conflict}` | NO: `path: PathBuf` | `path: String` via `to_string_lossy()` is LOSSY on non-UTF-8 paths (Linux): percent-encode bytes (`percent_encode(path.as_os_str().as_bytes())`) and decode in the bridge |
| `SaveReport` :147-158 | `{path, bytesWritten, hash, revision, overwroteExternal, consented}` | NO: `path`; `hash: u64` > 2^53 (R1) | `path` string; `hash` as hex `String` (display-only) or drop |
| `SaveAllReport` :164-169 | `{saved: SaveReport[], failed: [{path, message}]}` | NO: tuple `Vec<(PathBuf, String)>` | named-field DTO |
| `RenameReport` :178-199 | `{from?, to?, filesEdited: string[], openEdits: [{doc, edits}], editsApplied, willRenameOps, didRenameNotified}` | NO: `PathBuf`, tuple `Vec<(DocHandle, Vec<TextEdit>)>` | named-field DTOs |
| `ApplyCodeAction` :202-220 (`Edits(..)`, `Command(..)`, `EditAndCommand{..}`) | tagged union | NO: two tuple variants (R6) | `{kind: "edits", edits} \| {kind: "command", command} \| {kind: "editAndCommand", edits, command}` |
| `CloseReport` :223-237 | `{root, closed, closedDocs, saved, discarded, dirtyBlocked}` | NO: 5 `PathBuf` | strings (percent-encoded) |
| `FindQuery` :253-262 | `{pattern, isRegex, case, wholeWord}` | YES (input DTO) | — |
| `FindMatch` :290-299 | `{range, lineCol, matchedText}` | NO: `matched_text: Box<str>` | `String` |
| `ReplaceScope` :301-311 | `#[prop(tag = "kind")]` → `{kind: "one", range} \| {kind: "all"}` | YES (unit + named-field) | — |
| `CompletedResult` :313-331 | all 8 variants are tuple variants | NO (R6) | `{kind: "completion", items} \| {kind: "hover", hover} \| … \| {kind: "error", error}` — w29-bind B5: the spike's `resultKind` summary is lossy |
| `Completed` :335-343 | `{request, doc, rev, result}` | after the DTO above | — |
| `AppEvent` :349-458 | 12 named-field variants ✓ except `Completed(Completed)` (tuple) | NO: `PathBuf` in `IndexReady.root`, `SessionRestored.root/tabs`, `FileChanged.path`, `RescanNeeded.root`, `BackupOffered.path/backup`; `engine: EngineId` (scode-index lib.rs:44, unit ✓) | `#[prop(tag = "kind")]` DTO with `Completed{ value: CompletedDto }`; strings for paths |
| `PendingRequest<T>` :463-577 | — | NO (mpsc `Receiver`, `Arc<CompletedHub>`) | never return it: async fn → `Promise<T>` that awaits `wait()`; `poll_events` delivers `Completed` independently |
| `HighlightRange = ByteRange` :707 | `{start, end}` bytes | YES | name it `ByteRange` in TS |
| **Returned by `App` but declared elsewhere** | | | |
| `TokenBatch` token.rs:217-225 / `EditorToken` :191-196 / `TokenKind` :15 | `{tokens: [{range: ByteRange, kind}], complete, nextFrom}`; 8 kinds string union | YES | BYTES (R11): the NSH highlighter API is byte-based, so pass through unchanged on that path |
| `Option<(ByteRange, ByteRange)>` `bracket_at` features.rs:670 | tuple | NO | `{open: ByteRange, close: ByteRange} \| null` |
| `Vec<(usize, f32)>` `palette` search.rs:349 | tuple | NO | `{index, score}[]` |
| `Capabilities` trust.rs:22-31 | `{lsp, extensions, tasks, autosaveOutsideWorkspace}` | YES | — |
| `DiagnosticOut` scode-lsp features.rs:70-81 | `{range: LineColRange, severity, message, source?, code?}` | NO: `severity: u8`, `Box<str>` ×3 | `severity: u32`, `String`s; add `tags`/`related` (060 §6) when the core grows them |
| `CompletionItemOut` features.rs:184-195 | `{label, kind?, detail?, documentation?, insertText?}` | NO: `Box<str>` ×4 | `String`s; **missing fields** vs 060 §6: `additionalTextEdits`, `isIncomplete`, `filterText`, `sortText` → core change |
| `HoverOut` :225-230 / `LocationOut` :270-276 / `CommandOut` :282-290 | `{text, range?}` / `{uri, range}` / `{title, command, arguments}` | NO: `Box<str>`; `arguments: Vec<serde_json::Value>` (documented exception :289) | `String`s; `arguments` via nsh `JsonValue` (`unknown`) or `String` (JSON text) |
| `CodeActionOut` :293-303 | `{title, kind?, edit?, command?}` | NO: `edit: Option<ApplyPlan>` has private ops (features.rs:691-692) | DTO `{title, kind, hasEdit, hasCommand, index}`; apply by index through `apply_code_action` |
| `ServerStatus` scode-lsp server.rs:157-169 / `ServerState` :53-68 | `{serverId, state, detail, queueLen, failures}` | NO: `Box<str>` ×2 | `String`s; `state` PropEnum (`"starting"`, `"ready"`, `"degraded"`, `"failed"`) |
| `SearchReport` scode-search lib.rs:64-73 | `{files, matches, truncated, cancelled, partial, binarySkipped, elapsed}` | NO: `elapsed: Duration` (R8) | `elapsedMs: number` (truncation fine for display) |
| `FileMatch` text.rs:712-724 | `{path, line, columnUtf16, range: Utf16Range, lineText}` | NO: `path`, `line_text: Box<str>` | string (percent-encoded path), `String` |
| `StructuralMatch` structural.rs:357-371 | `{path, range, matchedText, captures, fixPreview?}` | NO: `path`, `Box<str>`, `captures: Vec<(String, TextRange)>` | `{name, range}[]` |
| `TextQuery` text.rs:89-107 (input) | `{pattern, case, wholeWord, isRegex, include[], exclude[], maxResults, followSymlinks}` | YES | — |
| `StructuralQuery` structural.rs:263-282 (input) | `{language, pattern, rule?, fix?, optInLarge, maxResults, fuelNodes, followSymlinks}` | NO: `language: LangId` (newtype), `rule: Option<RuleSpec>` with `Box<RuleSpec>` recursion and `BTreeMap<String, ConstraintSpec>` (R8) | bridge takes `{language: string (pack name), ruleYaml?: string}` and calls `RuleSpec::from_yaml` (structural.rs:240) + registry lookup |
| `CancelToken` cancel.rs:32 | — | NO (`Arc<CancelState>` private) | bridge keeps a `searchId → CancelToken` map; `cancel_search(id)` |
| `PathMatch` scode-index lib.rs:83-92 | `{path, score, frecency, source}` | NO: `path` | string; `source` PropEnum |
| `AppConfig` lib.rs:66-78, `Recipes`, `FileSystem`, `Registry` | — | NO (traits/`PathBuf`/`Duration`) | bridge-internal; never cross |

## Precision evidence (`w29-uiready-probe dto`, deterministic)

| value | JSON | `(n as f64) as u64 == n` |
|---|---|---|
| `Revision(2^53)` | `9007199254740992` | true |
| `Revision(2^53+1)` | `9007199254740993` | **false** (JS sees 9007199254740992) |
| `Revision(u64::MAX)` / `RequestId(u64::MAX)` | `18446744073709551615` | true only because float→int conversion saturates at `u64::MAX`; not a safety proof |

Serde round-trips (Rust→JSON→Rust) pass for all 26 proto DTOs (`DTO_ROUND_TRIP_ALL_OK=true`); the lossy points are all at the JS boundary, never inside serde.
