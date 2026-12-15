# W29 — `w29-uiready` = `w29-uiready`: UI-readiness contract audit (pi agent; read-only; no spike)

Depends on: common rules; ALL of `docs/prd/*.md` (UI-facing sections: 020 ux, 040, 050, 060, 080 ui-nsh, 090,
100, 110 security/trust), ADR-0002, ADR-0011, `docs/project-structure.md`, `references/nsh/website/docs/rust.md`
(type-mapping rules for `#[derive(JsObject)]`, `ModuleCx` Promises, sync < 1 ms), `crates/scode-app/src/**`,
`crates/scode-proto/src/**`, `crates/scode-app/tests/app.rs` (D1 script). You may build one tiny probe
(`research/probes/w29-uiready/`, per the common rules) to JSON-round-trip every public DTO and to time the
sync-candidate calls on a 10k-line doc — nothing else.

Deliver `research/notes/w29-uiready.md` as the **binding contract** a TSX author would need:
1. **Capability matrix**: every UI-facing capability the PRDs name (file tree/actions, open/save/reload/revert,
   trust prompts, find/replace in file and across files, quick open, palette, cursor capabilities, diagnostics
   and code actions, conflicts (DeletedOnDisk etc.), session restore, settings, i18n, themes, status) × the
   `scode-app` API (file:line) × status (exposed / internal-only / missing) × latency class (sync-safe or
   async, measured or reasoned with the I/O it does) × PRD budget. Anything "missing" is a gap with severity.
2. **DTO audit**: every public type in `scode-app/src/types.rs` and `scode-proto/src/*` → its JS shape per
   the nsh rules; flag every type that would not cross losslessly (u64/i64 precision, enums with data,
   `PathBuf`, `Duration`/`SystemTime`, `char`, byte vs UTF-16 offsets per ADR-0002, `Option<T>` mapping,
   newtype wrappers) with the exact change needed (report only).
3. **Event contract**: every event variant, when it is emitted, coalescing rules, ordering guarantees, and
   what a TSX signal needs from it (e.g. diagnostics arrival generations, revision stamps).
4. **Lifecycle**: init → open project → … → shutdown; what the UI must call in which order; window close with
   dirty docs; trust revocation mid-session; project deletion; session restore on launch.
5. **Error contract**: every `ScodeError` code → what the UI shows / does (retry, prompt, banner).
6. **First-connection checklist**: the exact ordered list of calls a minimal TSX window makes to reach "an IDE
   that works", using the D1 script as the reference, with the known gaps and severities.
7. **For the owner**.
