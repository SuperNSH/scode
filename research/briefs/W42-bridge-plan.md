# W42 — `w42-bridge-plan`: the `ext/scode-native` implementation plan (design only, no code)

| | |
|---|---|
| Status | active |
| Owner | orchestrator (t5g) |
| Last updated | 2026-12-16 |
| Depends on | `research/notes/w29-bind.md` (spike, DTO audit, classification), `research/notes/w29-uiready.md` (+ `research/probes/w29-uiready/contract/*`), `research/probes/w29-bind/` (spike sources), `docs/adr/0013-shared-editor-document.md`, `docs/project-structure.md` §5, `docs/prd/080-ui-nsh.md`, `docs/prd/030-architecture.md` §2/§7, `crates/scode-app/src/**` (the API as of HEAD, including W32a additions: `list_dir`, converters, `save_as`, `set_eol`, `shutdown`, tab state), `references/nsh/website/docs/rust.md` |

Write `/home/thragg/nsh/scode/research/notes/W42-bridge-plan.md` (≤ 160 lines): the plan a Rust engineer
follows to build `ext/scode-native` as a typed wrapper with no logic:
1. Module map: every `scode-app` public fn (enumerate from the source at HEAD) → nshm module/class/method,
   sync (Promise via `ModuleCx`) vs sync export, with the measured latency class from w29-bind/uiready.
2. DTO mirror table: every crossing type → `#[derive(JsObject)]` DTO (paths percent-encoded, newtypes as
   numbers, tuple variants as tagged objects, `ErrorCode` as `code` string, `elapsedMs`), with the exact
   rule cited (w29-bind §3, w29-uiready §2).
3. Document path under ADR-0013: the bridge implements the `scode-proto` document-source over `EditorDocument`;
   the frame loop calls `poll_events(0)` and awaits a Promise otherwise; `apply_edits`/code-action edits go to
   `EditorDocument::edit` (no `value` prop echo); what changes for the W29 spike's `document_edited` flow.
4. Event contract → TSX signals: one tagged batch per poll, coalescing rules, the diagnostics generation rule.
5. Error mapping: `ScodeError` → `Error & { code, retryable, detail }`; localise on `code`.
6. Tests: `nsh test` D1 through the real bridge (as in the spike), the first-connection checklist from
   w29-uiready §6 as the smoke script, generated `.d.ts` type-check, and the typing-path measurement
   (ADR-0013 line: zero full-text crossings per revision).
7. Ordered task list with dependencies and the W32b APIs (settings, restart_lsp, streaming search) included.
Read-only; cite file:line for every API. No subagents.
Finish with exactly `hc send t5g 'w42-bridge-plan: DONE <n_fns_mapped> <headline>'` — then stop.
