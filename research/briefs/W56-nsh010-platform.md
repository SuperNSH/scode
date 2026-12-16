# W56 — `w56-nsh010-platform`: everything in 0.10 that changes the bridge plan or the toolchain

Depends on: W56 common; `CHANGELOG.md` diff `d972f1e..v0.10.0`; `docs/dev/rust-modules.md`, `rust-classes.md`,
`api-naming.md`, `repository-map.md`, `workflow.md`, `tooling.md`, `signed-packages.md`, `reactive-components.md`,
`performance.md`, `extensions.md`, `sandbox.md` (diff them); the 224 commits grouped by area (`git log --oneline
d972f1e..v0.10.0`), with `crates/nsh-macros/**`, `crates/nsh-core/src/element/value.rs`, `crates/nsh-testing/**`,
`crates/nsh-engine/src/perf.rs`, `crates/nsh-package/**` read at the tag.

1. **nshm/bridge contract changes** that affect `research/notes/W42-bridge-plan.md`: `JsObject` derive rules
   (`value.rs`, macros) — any new supported types (e.g. #5588 `JsValue` for `BTreeMap`/`HashMap`), tuple/newtype
   handling, `PropEnum` naming; `ModuleCx` Promise rules; `.d.ts` generation; package parts declaration (#6155) —
   what an app must declare now; `native_module` naming; sync-call budget statements. Produce a "0.10 deltas"
   table the bridge implementor applies to the plan.
2. **Runtime/JS changes** with perf or semantics impact on our UI: quickjs-jit 0.15.0 (#6298), reactive batching /
   linked signals / async computed / Loading (#6257, #6307), `Core::component_event` and JS delivery changes
   (do listeners still gate `data_js`?), event payload construction; UTF-16 surrogate handling (#6246) — relevant
   to our UTF-16 contract (ADR-0002).
3. **Perf monitoring**: what `perf.rs` / `EngineControl::work_counts` / CommitPhases expose now (the brief's
   measurement plan relies on them) — list the counters by name with `file:line`.
4. **CLI/toolchain**: `nsh check/test/run/build/package` flag changes, the describer/type generation flow, the
   headless test runner (`nsh-testing`) — what the W29 binding spike must change to run on 0.10 (it used 0.9.0:
   `research/notes/w29-bind.md`).
5. **Components an IDE uses** (read `docs/dev/diff.md`, `dock.md`, `data-table.md`, `tree`/list docs, `commands.md`,
   `extensions.md`): what is new or improved vs 0.9 and which PRD 080/020 features it covers (explorer tree, diff view,
   terminal, palette, settings UI).
Deliver per the common brief.
