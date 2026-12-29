# Audit v3 follow-up — `fix/ext-scope` (`crates/scode-ext` + `services/scode-ext-host`): scope enforcement, guest error cap, `skippedReasons`

| | |
|---|---|
| Status | done — the three follow-up items of `research/notes/audit-v3-fix-ext.md` (scope LOW, follow-ups 3 and 4) fixed red-first; nothing deferred in this scope |
| Owner | fix-ext-scope subagent (pi `zai/glm-5.4`, terminal `t1jh`); orchestrator `t1fs` |
| Last updated | 2026-12-24 |
| Depends on | `/home/thragg/cache/audit-fix-followup-prompt.md` (F3), `research/notes/ROOT-CORE-SUMMARY.md` §16, `research/notes/audit-v3-fix-ext.md` (the deferred LOW, follow-ups 1/3/4), `research/notes/core-ext-host.md` (D14, R4) |
| Branch / worktree | `fix/ext-scope` @ `/home/thragg/nsh/scode-wt-fix-ext-scope` (cut from `master` `2dca108`); 2 commits `852fcbd`, `6110a95`, no merge |

Verified = read/run on this box (Linux, debug builds, `CARGO_BUILD_JOBS=2`, build slot 1). Assumed = stated as such.
Owned and touched: `crates/scode-ext/**`, `services/scode-ext-host/**`, this note. Nothing under `docs/`, `specs/`, UI
or NSH files; `#![forbid(unsafe_code)]` and `#![deny(missing_docs)]` intact (`zero_idle` and
`host_suite::source_keeps_one_clock_*` source scans still pass); no new dependency (`Cargo.toml`/`Cargo.lock` untouched).

Commands: `bash ~/cache/fes.sh <root|host> <cargo args>` = the guard of the brief (free ≥ 3 GiB, `flock -o
$TMPDIR/cargo-slot-1.lock`, `CARGO_BUILD_JOBS=2`, `CARGO_TARGET_DIR=$HOME/cache/fix-ext-scope-target`).

**Final gate** (run on the committed tree `6110a95`): `cargo fmt --all -- --check` clean in the root workspace and
in `services/scode-ext-host`; `cargo clippy -p scode-ext --all-targets -- -D warnings` clean with and without
`--features wasm`; `cargo clippy --all-targets -- -D warnings` in `services/scode-ext-host` clean; `cargo doc -p
scode-ext --no-deps` builds (the three `wasm::…` unresolved-link warnings of the lib doc without the `wasm`
feature are pre-existing). Tests: `cargo test -p scode-ext` **51 passed / 0 failed / 0 ignored** (was 41);
`cargo test -p scode-ext --features wasm` **66 / 0 / 0** (was 54); `services/scode-ext-host` **44 passed / 0
failed / 1 ignored** (was 36 / 0 / 1; the ignored one is the pre-existing 60 s idle variant).

| test binary | passed | ignored | new |
|---|---:|---:|---|
| `scode-ext` lib unit tests | 44 | 0 | +8 (`scope::tests::*`), `receipt::tests::receipt_json_shape` extended |
| `scode-ext` `tests/props.rs` | 6 | 0 | +2 (`scope_matcher_agrees_with_a_brute_force_reference`, `adversarial_scope_patterns_stay_inside_the_caps`) |
| `scode-ext` `tests/wasm_host.rs` (`--features wasm`) | 15 | 0 | +2 (`followup_3_*`) |
| `scode-ext` `tests/zero_idle.rs` | 1 | 0 | |
| `scode-ext-host` lib unit tests | 2 | 0 | |
| `scode-ext-host` `tests/scope.rs` (new) | 8 | 0 | +8 |
| `scode-ext-host` `tests/audit_v3.rs` | 8 | 0 | `m32_*` asserts `skippedReasons` |
| `scode-ext-host` `tests/host_suite.rs` | 19 | 0 | `install_omissions_fail_closed`: the `workspace:w1` install names `workspaceId` |
| `scode-ext-host` `tests/lifecycle.rs` | 7 | 1 | |

## Findings and fixes

Every red run below was executed on the pre-fix tree (`2dca108` plus the new tests only); the red logs are
`~/cache/tmp/fes-red-{root-item2,host-m32,host-scope-final}.log`.

### 1. Extension `scope` enforcement (audit-v3-fix-ext.md "LOW `scope` is stored but never enforced", follow-up 1)

| id | file:line (after) | fix | test | red → green |
|---|---|---|---|---|
| matcher | `crates/scode-ext/src/scope.rs:42` (`Scope::parse`), `:106` (`refusal`), `:132` (`workspace_mismatch`), `:160` (`local_path`), `:182` (`normalise_path`), `:266`/`:292` (`RootPattern::parse`/`matches`), `:364` (`glob_match`) | new pure module: `""`/`global` → unrestricted; `roots:<p>,<p>` → the uri must be a local `file:` path (`file://` or `file://localhost/`, percent-decoded) that is lexically normalised (`//`, `.`, `..`) and matches one pattern; `workspace:<id>` → the document's workspace id must equal `<id>`. Patterns: `*` = a run inside one segment, `?` = one character, a segment that is exactly `**` = any number of segments (incl. none), a wildcard-free pattern = the directory and everything under it (`/proj` covers `/proj/a.rs`, not `/project/x.rs`); case-sensitive. Greedy two-cursor walk over segments with backtracking to the last `**` only: no regex, no recursion, one allocation per check (the normalised path). **API:** `Scope::{parse, text, kind, is_global, refusal, allows, workspace_mismatch}`, `RootPattern::{parse, text, matches}`, `local_path`, `normalise_path`, `valid_workspace_id`, consts `MAX_SCOPE_BYTES`, `MAX_WORKSPACE_ID_BYTES` (256), `MAX_PATH_BYTES` (4096), `REFUSAL_PREFIX` (`"denied: scope "`); re-exported from the crate root | lib `scope::tests::parse_accepts_the_three_kinds_and_refuses_the_rest`, `local_path_strips_the_scheme_decodes_and_normalises`, `normalise_is_lexical`, `star_stays_inside_a_segment_and_double_star_crosses`, `question_mark_is_exactly_one_character`, `directory_pattern_covers_itself_and_everything_under_it`, `matching_is_case_sensitive`, `adversarial_patterns_finish`; `tests/props.rs::scope_matcher_agrees_with_a_brute_force_reference` (512 cases: the matcher against an exhaustive recursive reference over `[/ab*?]{0,8}` patterns and `[/ab]{0,8}` paths), `adversarial_scope_patterns_stay_inside_the_caps` | new code (no prior matcher); the property test found one real defect while it was being written — the root path `/` had one empty segment where the split pattern had two (shrunk case `*` vs `/`) — fixed by `Cursor::new` (`scope.rs:345`); **measured**: 3 adversarial patterns ≤ 1024 B over 4 KiB paths, **1.43 ms per round** (debug, 100 rounds), asserted < 20 ms |
| receipt validation | `crates/scode-ext/src/receipt.rs:103` (`validate`), `:65` (field doc) | `validate` now parses the scope (`E_PARSE "receipt scope invalid"`, detail = the parse reason); an empty scope stays invalid for a receipt (a receipt names its scope explicitly) although `Scope::parse("")` is accepted for callers without one | lib `receipt::tests::receipt_json_shape` (extended: `bogus`, `Global`, `roots:`, `workspace:` refused; `global`, `roots:/proj/**,/elsewhere`, `workspace:w1` accepted); host `tests/scope.rs::invalid_scopes_are_refused_at_install` | red (host): `install { scope: "bogus" }` → **`ok`, a receipt with `"scope":"bogus"` written** → green: `E_PARSE` for `bogus`, `roots:`, `workspace:`, `Global`, `global:x`, `roots:,/a`; the host has only the one valid extension afterwards, its receipt says `global` |
| install gate | `services/scode-ext-host/src/service.rs:472-510` (`install`: `Scope::parse` at `:491`, workspace check at `:497`), `:1081` (`workspace_required`), `:1096` (`validate_workspace_id`) | the scope is parsed after the package is consumed (same position as the former `install needs a scope`, so one `install` request still consumes exactly one container) and before anything is compiled or replaced; a `workspace:<id>` scope with `workspaceId` missing or different → `E_PERMISSION "scope workspace:<id> needs workspaceId <id>, the install names none\|<other>"`; `workspaceId` shape (1..=256 plain bytes) is `E_PARSE` before the package is read; the parsed `Scope` is kept in `Installed.scope` (`:375`) and reaches every `EditorBackend` through `instantiate` (`:566`), the trial instantiation included (a start function that reads is scoped too) | host `tests/scope.rs::workspace_scope_needs_the_matching_workspace_id_on_every_request` (lines 280-301), `invalid_scopes_are_refused_at_install`; `host_suite::install_omissions_fail_closed` (one input line updated, see "Existing test changed") | red: `install { scope: "workspace:w1" }` without `workspaceId` → **`ok`** → green: `E_PERMISSION` (none and `w2`), `ok` with `w1` |
| read gate | `services/scode-ext-host/src/service.rs:256-279` (`EditorBackend::editor_read`, `refusal` at `:269`), `:690-693` (surfacing), `:70` (`DENIED_BY_SCOPE`); `src/document.rs:50` (`Document.workspace_id`), `:83` (`with_workspace_id`) | `editor_read` asks the instance's scope with the snapshot's uri and its `workspaceId` (`document { workspaceId }`, stored with the snapshot; absent = unknown); a refusal is the crate's string `denied: scope …` returned to the guest, and `call` surfaces it for `op == "editor.read"` as `E_PERMISSION "editor.read outside the granted scope"` with the refusal text in the detail (next to the existing `DENIED_PREFIX` mapping). **Decision — the `document` push is never refused for scope**: one snapshot serves every extension, so refusing would let a `roots:` extension block a global one; reads fail per extension instead | host `tests/scope.rs::global_scope_reads_any_document_without_a_workspace`, `roots_scope_reads_inside_and_refuses_outside_without_refusing_the_push`, `roots_scope_denies_lexical_escapes_and_foreign_uris`, `roots_patterns_star_star_question_and_directory_prefix` | red: `roots:/proj/**` read `file:///proj/../etc/passwd`, `file:///proj/%2e%2e/etc/passwd`, `file:///project/x.rs`, `file:///projx`, `file://server/share/a.rs`, `untitled:Untitled-1`, `/proj/a.rs` and `file:///elsewhere/b.rs` → **`ok {"text":"secret\n"}` / `"outside\n"`** (the deferred LOW reproduced again, plus the escapes); `roots:/p*/src/*.rs` read `/proj/a.rs` → `ok`; `global` + `workspaceId` on `call` → `E_PARSE unknown parameter "workspaceId"` → green: every outside uri is `E_PERMISSION "editor.read outside the granted scope"` with `denied: scope roots:/proj/** does not cover file:///proj/../etc/passwd` in the detail; inside uris serve (`file:///proj/./src/../a.rs`, `file://localhost/proj/a.rs`, `file:///proj//a.rs`, `file:///proj/a%20b.rs`, `file:///proj` itself); `*` does not cross `/` (`/proj/src/nested/main.rs` refused by `/p*/src/*.rs`), `?` is exactly one char (`/proj/ab.rs` only), `/proj` covers `/proj` and everything under it but not `/project/…` or `/projx`; the global bystander reads the same refused document (`outside\n`); `status.extensions[].scope` shows the scope, fault `null`, both active |
| call / event gate | `services/scode-ext-host/src/service.rs:627-654` (`call`, check at `:646`), `:706-786` (`event`, checks at `:723`/`:729`/`:739`/`:747`, reply at `:783`) | `call` and `event` take an optional `workspaceId`; a `workspace:<id>` extension is refused `E_PERMISSION "scope workspace:<id> needs workspaceId <id>, the call\|event names …"` when it is missing or different — **a broadcast (`id: "*"`) skips that extension instead** (`skipped`, `skippedReasons[id] == "scope"`, it stays active and untouched) so one extension cannot block the others; `roots:` scopes never gate `call`/`event` (they are not about a document) | host `tests/scope.rs::workspace_scope_needs_the_matching_workspace_id_on_every_request` (lines 302-400) | red: same install red as above; green: document pushed without `workspaceId` → read refused although the call names `w1` (`denied: scope workspace:w1 requires workspaceId w1, the document carries none`); document pushed with `w2` → refused; document with `w1` and `call` without / with `w2` → `E_PERMISSION` (the guest never runs), with `w1` → served; the global bystander reads without any `workspaceId`; `event { id: "w" }` without `workspaceId` → `E_PERMISSION`, with `w1` → delivered; `event { id: "*" }` without → `delivered ["g","plain"]`, `skipped ["w"]`, `skippedReasons {"w":"scope"}`; with `w1` → delivered `["w","g","plain"]`, `skippedReasons {}` |

Not reproduced / disproved: none for this item — the LOW reproduced exactly as the previous pass described.

### 2. Guest error string cap (audit-v3-fix-ext.md follow-up 3)

| id | file:line (after) | fix | test | red → green |
|---|---|---|---|---|
| cap | `crates/scode-ext/src/wasm/mod.rs:49` (`MAX_GUEST_ERROR_BYTES = 16 KiB`), `:573` (`kept_guest_error`), `:467-476` (`Instance::call`), `:429-436` (`Instance::activate`) | the guest's `err` string is kept up to 16 KiB (on a character boundary); the `E_PARSE "extension refused {op}: …"` message is bounded by that and the detail says `guest error string cut at <kept> of <real> bytes`. Applied to the **`activate` refusal as well** (same `result (error string)` channel: the fault detail was `activate refused: <whole string>`), with the note appended in parentheses. wasmtime's own lift of the string (bounded by the 64 MiB memory cap) is the only remaining copy | crate `tests/wasm_host.rs::followup_3_guest_error_string_is_capped_at_16_kib`, `followup_3_activate_refusal_string_is_capped_at_16_kib` (fixtures `services/scode-ext-host/tests/fixtures/huge_error.wat`: `call("boom")` answers `Err(<102 400 × 'b'>)`; `activate_huge_error.wat`: `activate` answers it); host `tests/scope.rs::followup_3_guest_error_string_is_capped_before_it_reaches_the_host` | red (crate): message **102 424 bytes**, no detail / activate detail **102 418 bytes** → green: message **16 408 bytes** (24 prefix + 16 384), detail 47 bytes `guest error string cut at 16384 of 102400 bytes`; activate detail **16 452 bytes** = `activate refused: bbbb… (guest error string cut at 16384 of 102400 bytes)`; the instance is not faulted by a refused `call` and still echoes. red (host): the wire reply had `detail: None` (the child loop cut the message to 4096 bytes but the host had already built the 100 KB error) → green: `E_PARSE` with the cut detail, `echo` still answers, fault `null`, `active 1` |

The host-side `h3_guest_error_over_64_kib_*` test (unchanged) stays green: its message cap of 4096 bytes is the
wire cut, which now applies to an already-bounded error.

### 3. Event `skipped` reason (audit-v3-fix-ext.md follow-up 4)

| id | file:line (after) | fix | test | red → green |
|---|---|---|---|---|
| `skippedReasons` | `services/scode-ext-host/src/service.rs:716-786` (`event`; reasons at `:723`, `:739`, `:747`; reply `:783`), `:72-74` (constants) | backward compatible: `skipped` stays the array of ids every existing test asserts; the same reply carries `skippedReasons: { "<id>": "inactive" \| "not_visited" \| "scope" }` (`{}` when nothing was skipped) | host `tests/scope.rs::event_reply_names_why_each_extension_was_skipped`; `tests/audit_v3.rs::m32_cancelling_a_broadcast_keeps_the_extensions_not_visited` (one assertion added, `:288`) | red: `skippedReasons` absent (`Null` vs `{"b":"inactive"}`; `Null` vs `{"c":"not_visited"}` in m32) → green: both; `event_fields_are_redacted_by_grants` (`skipped == ["plain"]`) and `install_activate_call_event_deactivate_close` unchanged and green |

## Existing test changed (protocol-driven, intent kept)

`services/scode-ext-host/tests/host_suite.rs:729` — `install_omissions_fail_closed` installed `d` with
`scope: "workspace:w1"` and no `workspaceId` and expected `ok`. Under the owner decision a `workspace:<id>`
scope needs the matching `workspaceId`, so the request now carries `"workspaceId": "w1"`; the assertion
(grants default to `[]`, two extensions installed) is the same. No other existing assertion was touched.

## Protocol (for `docs/ARCHITECTURE-EXTENSIONS.md` §6.3 and PRD 070 §7)

**Scope grammar** (`scode_ext::scope`, parsed at install and on every loaded receipt line):

| scope | meaning | checked against |
|---|---|---|
| `global` | unrestricted | nothing |
| `workspace:<id>` | one workspace; `<id>` = 1..=256 bytes, no control or whitespace | `workspaceId` of the request / of the pushed document |
| `roots:<pattern>,<pattern>…` | local documents whose path matches any pattern; the whole scope ≤ 1024 bytes, every pattern non-empty | the uri of the pushed document, at `editor.read` only |

Pattern: POSIX path over `/`-separated segments, lexically normalised like the document path (`//`, `.`, `..`
resolved; a leading `/` kept, a trailing one dropped). `*` matches any run of characters inside one segment
(never `/`), `?` exactly one character, a segment that is exactly `**` any number of segments including none,
`**` glued to other characters is a `*` run inside the segment. A pattern with no `*`/`?` is a directory: it
covers itself and everything under it (`/proj` covers `/proj/a.rs`, not `/project/x.rs`). Case-sensitive. A
relative pattern never matches a `file:` document (those are absolute). Document path = `file:///p` or
`file://localhost/p` (authority case-insensitive), percent-decoded (escapes that are not valid UTF-8, or a
control character, or a path over 4096 bytes → not covered), normalised. Any other scheme (`untitled:`,
`https:`, a bare path) is never covered by a `roots:` scope. Matching never touches the filesystem (no symlink
resolution): `..` escapes are refused lexically.

**Requests** (JSON params of the custom op; all additions are optional and additive):

```
install   { id?, grants?, scope, source, workspaceId? }   scope: "global" | "workspace:<id>" | "roots:<p>,…"
call      { id, op, params, workspaceId? }
event     { id: "x" | "*", event: { kind, fields }, workspaceId? }
document  { doc?: { uri, language-id, revision }, text, more?, workspaceId? }   first chunk carries doc and workspaceId
```

`workspaceId` = 1..=256 bytes without control/whitespace characters; anything else → `E_PARSE "workspaceId must
be 1..=256 plain bytes"`. Unknown parameters on any op stay `E_PARSE` (so `activate`, `deactivate`, `close`
accept no `workspaceId`).

**Enforcement** (`scode-ipc/v1` replies):

| where | rule | refusal |
|---|---|---|
| `install` | `scope` must parse; `workspace:<id>` needs `workspaceId == <id>` | `E_PARSE "scope invalid"` (detail: the reason) — receipt text `E_PARSE "receipt scope invalid"`; `E_PERMISSION "scope workspace:<id> needs workspaceId <id>, the install names none\|<x>"` |
| `document` | never refused for scope; `workspaceId` is stored with the snapshot (absent = unknown); a later chunk of an open document may repeat it, a different one is `E_CONFLICT "a chunked document is still open for another workspace"` | — |
| `call` | `workspace:<id>` needs `workspaceId == <id>` before the guest runs | `E_PERMISSION "scope workspace:<id> needs workspaceId <id>, the call names none\|<x>"` |
| `call` with `op == "editor.read"` | the host's `editor-read` answer for the snapshot: `roots:` against the uri, `workspace:<id>` against the snapshot's `workspaceId` | guest gets the string `denied: scope <scope> does not cover <uri>` / `denied: scope workspace:<id> requires workspaceId <id>, the document carries none\|<x>`; the reply is `E_PERMISSION "editor.read outside the granted scope"`, detail = the guest's error text |
| `event { id: "x" }` | as `call` | `E_PERMISSION "scope workspace:<id> needs workspaceId <id>, the event names none\|<x>"` |
| `event { id: "*" }` | an out-of-scope target is not visited | it is listed in `skipped` with `skippedReasons[id] == "scope"`, stays active, is not faulted |
| `status` | `extensions[].scope` = the scope as installed | — |

**`event` reply**: `{ "delivered": [{ id, removed }], "skipped": ["<id>", …], "skippedReasons": { "<id>":
"inactive" | "not_visited" | "scope" }, "failed": [{ id, error }] }` — `skipped` unchanged (bare ids);
`skippedReasons` is new and always present (`{}` when nothing was skipped); `inactive` = installed but not
activated, `not_visited` = the broadcast was cancelled before reaching it, `scope` = above.

**Guest error strings**: a guest `err` (from `call` or `activate`) is kept up to 16 KiB (`wasm::MAX_GUEST_ERROR_BYTES`);
`call` → `E_PARSE "extension refused <op>: <kept ≤ 16 KiB>"` with detail `guest error string cut at <kept> of
<real> bytes` when cut; `activate` → the sticky `protocol` fault with detail `activate refused: <kept> (guest error
string cut at … )`.

**Compatibility**: additive. Requests without `workspaceId` behave as before for `global` and `roots:`
extensions; a `workspace:<id>` extension that worked before (its scope was never checked) now needs its
`workspaceId` on `install`, `call`, `event` and on the `document` it reads — the one deliberate breaking case,
fixed at install time (`E_PERMISSION` names the needed id). Receipt NDJSON is unchanged in shape
(`scope` is the same string); a stored receipt line whose scope does not parse is skipped on load like any
other invalid line. `document` chunking (`more: true`) and `MAX_TEXT_BYTES` are unchanged.

## Not reproduced / disproved

| finding | proof | code changed? |
|---|---|---|
| — | every item of this workstream reproduced on the pre-fix tree (red logs above) | — |

## Follow-ups (outside this scope)

1. **Docs (F4):** `docs/ARCHITECTURE-EXTENSIONS.md` §6.3 and `docs/prd/070-extensions.md` §7 should carry the
   Protocol section above (scope grammar, `workspaceId` on four ops, "reads fail per extension, the push is
   never refused", `skippedReasons`, the 16 KiB guest error cap); `research/notes/core-ext-host.md` D14 gets a
   sibling for the scope refusal and R4 ("one snapshot per host") is now also the reason the push is not refused.
2. **Host wiring (`scode-app`, not in this worktree):** the app must send `workspaceId` with every `install`
   whose consent scope is `workspace:<id>`, and with the `document`, `call` and `event` requests of that window;
   a window without a workspace must not install a `workspace:`-scoped consent (the host refuses it).
3. **Events are not scoped by uri:** an extension holding `editor.read` still receives the `uri`, `text`,
   `language-id` and `revision` fields of events (`field_capability`) whatever its `roots:` scope, because an
   event is not a document read. If `roots:` should also hide events about documents outside the roots, that is
   a redaction rule to decide (strip the four fields per target when the event's `uri` is out of scope, or skip
   the target) — not done here: the owner decision names `editor.read` and `document` only.
4. **`skippedReasons` for a *targeted* `event` to an inactive extension** is `"inactive"` like the broadcast
   case; a targeted event to a quarantined (faulted) extension is still `failed` with the fault error (the
   guest is visited and refuses) — unchanged behaviour, recorded so the UI can tell the three apart.
5. **`workspaceId` is a string the host never interprets** beyond equality with the receipt's id; a workspace
   id containing whitespace is refused as malformed. If the app wants path-shaped workspace ids
   (`workspace:/home/me/proj`, as the crate's own tests use), they pass.
6. **Perf of the matcher** is O(path × pattern) in the worst case with both capped (4 KiB × 1 KiB → measured
   1.43 ms for three adversarial patterns in a debug build); it runs once per `editor.read` on the host thread
   inside the guest's 200 ms `editor.read` budget. If that ever shows in a profile, the `**`-free fast path
   (prefix/suffix compare) is the first thing to add.
