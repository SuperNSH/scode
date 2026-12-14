# Track H3 — verification of the Rust ecosystem wave

| Status | Final check (read-only inputs; this file is the only output) |
| Last updated | 2026-12-14 |
| Depends on | `research/briefs/H3-final-check.md`; cited docs/audits only |

1. STILL BROKEN — ADR-0011/0012 exist and are linked (`docs/README.md:233-234`), and their core/search/ecosystem pins match (`docs/adr/0011-rust-core-crates.md:16-26`; `docs/adr/0012-ecosystem-dependencies.md:17-27`), but neither cites or covers `research/rust-runtime-audit.md` (`0011:6` core+search only; `0012:5` ecosystem only) — no async-lsp/wasmtime/salsa decision in either ADR. Also `0012:20` longbridge "pin later" omits the audit's pinned-commit rule (`research/nsh-ecosystem-audit.md:382`).
2. APPLIED — `docs/prd/090-workspace-io.md:87-88` and `docs/adr/0010-file-index.md:19-20` route text search to `grep-searcher`/`grep-regex` (no fff-grep); no `search_text` anywhere in `docs/` (grep: none); pins exist at `docs/adr/0011-rust-core-crates.md:23` (`=0.1.18`/`=0.1.15`), though 090/0010 repeat names only.
3. STILL BROKEN — `docs/prd/030-architecture.md:111-120` and `docs/project-structure.md:67-75` list crate names with no version pins, so they cannot match the ADR pins for ropey/imara-diff/tree-sitter/grep-searcher/async-lsp/lsp-types/wasmtime; ADR-0011 itself has no async-lsp/wasmtime/rust-i18n pins (those are ADR-0004:14, ADR-0005:16, ADR-0012:27 `"4"`); 030 `scode-native` row (030:120) omits rust-i18n (project-structure:75 has it); both tables list `nucleo-matcher` ungated (030:115, project-structure:69) vs ADR-0011:26-27 deferred to M2.
4. APPLIED — `docs/prd/040-editor-substrate.md:91`: Editor already applied `insertText`/`range`; apply only `additionalTextEdits` via `edit()`. No `textEdit` re-application in 040.
5. STILL BROKEN — `docs/prd/060-lsp.md:49-53` has all (=0.2.4, `lsp-types =0.95.1`, 64 MiB `CappedLspReader`, bounded 512 queue, outgoing `$/cancelRequest`, G1-G3 fallback), but `docs/adr/0004-lsp.md:15` says only "0.95 line" (not 0.95.1) and ADR-0004:18-19 gives only generic frame/bounded-queue gates (no 64 MiB, no 512).
6. APPLIED — `docs/prd/070-extensions.md:59-62` + `docs/adr/0005-extension-runtime.md:16-18`: wasmtime directly, component model, pin `=50.0.4`, empty WASI/no preopens; extism only as rejected (ADR-0005:17), absent from 070.
7. APPLIED — `docs/adr/0009-desktop-backend.md:13-22` cites the nsh-perf-bench native-vs-GPUI numbers (73-78% vs ~27%, 22.2 ms vs ~5 ms, etc.) and `:36` the gpui-fast 0.1.22/0.1.23 mismatch; `docs/prd/100-performance.md:124-126` methodology only, "never its code" (numbers at 100:213-214 are not code).
8. STILL BROKEN — remaining contradictions/stale statements from this wave:
- (a) Search routing not propagated: `docs/prd/010-product-scope.md:141` "via the `fff-search` grep engine" and `docs/prd/080-ui-nsh.md:37` "(fff-search grep)" vs 090:87-88/ADR-0011:24-25 grep-searcher.
- (b) Backend not propagated: `docs/README.md:176` "native AppKit first… GPUI is a spike/fallback" and `docs/prd/080-ui-nsh.md:194` "Native backends first" vs ADR-0009:5,30-31 superseded / GPUI Fast leading on Linux/Windows (also 080:121-122).
- (c) `docs/prd/060-lsp.md:64-65` requests channel "unbounded per server" vs 060:51-52 bounded queue and `docs/prd/030-architecture.md:271` "No unbounded queues".
- (d) `docs/prd/060-lsp.md:131` additionalTextEdits "(P0: documented limitation)" vs 060:135-136 "Additional edits (P1)".
- (e) `nucleo-matcher` present-tense in 030:115, project-structure:69, `docs/README.md:233`, `docs/prd/110-security.md:78` ("currently only nucleo-matcher") vs ADR-0011:26-27 deferred to M2 after legal review.
- (f) `docs/prd/070-extensions.md:192-193` "Component model vs core wasm… decide at M4" vs decided components-only at 070:59-62 / ADR-0005:16-18.
- Links: NONE broken — mechanical check of every relative Markdown link under `docs/` resolves on disk.

BLOCKED: 1, 3, 5, 8