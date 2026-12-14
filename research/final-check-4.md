# Track H4 — re-check of final-check-3 items 1, 3, 5, 8

| Status | Re-check (only items 1, 3, 5, 8 from final-check-3) |
| Last updated | 2026-12-14 |
| Depends on | `research/final-check-3.md`; only docs cited there |

1. APPLIED
- 1a Runtime-audit citation/coverage: APPLIED — `docs/adr/0011-rust-core-crates.md:6-7` now cites `research/rust-runtime-audit.md`.
- 1b async-lsp/wasmtime/salsa decision: APPLIED — 0011:29-33 pins `async-lsp =0.2.4`/`lsp-types =0.95.1`, `wasmtime =50.0.4`; "No salsa in MVP; gates in runtime audit §4".
- 1c longbridge pinned-commit rule: APPLIED — `docs/adr/0012-ecosystem-dependencies.md:20` "pin an exact commit when adopted, never a branch" (cf. `research/nsh-ecosystem-audit.md:382`).

3. STILL BROKEN (partial)
- 3a Pins in 030/project-structure: APPLIED — `docs/prd/030-architecture.md:112-113,115,118-119` and `docs/project-structure.md:67,69-71,73` now pin ropey/imara-diff/tree-sitter/grep-searcher/async-lsp/lsp-types/wasmtime exactly as ADR-0011.
- 3b ADR-0011 pins: STILL BROKEN for rust-i18n — async-lsp/wasmtime APPLIED at 0011:29-33, but rust-i18n still absent from ADR-0011; 0012:27 has only `"4"` vs `rust-i18n (=4.2.4)` at 030:120/project-structure:75.
- 3c 030 `scode-native` rust-i18n: APPLIED — 030:120 now lists `rust-i18n (=4.2.4)`.
- 3d nucleo-matcher gating: APPLIED — 030:115/project-structure:69 now `nucleo-matcher (=0.3.1, M2)`, matching ADR-0011:27-28 deferred-to-M2.

5. APPLIED
- 5a lsp-types pin: APPLIED — `docs/adr/0004-lsp.md:14-15` now `async-lsp =0.2.4` + `lsp-types =0.95.1` (not "0.95 line").
- 5b frame/queue gates: APPLIED — ADR-0004:18-20 now 64 MiB `CappedLspReader`, bounded queue (512); matches `docs/prd/060-lsp.md:49-53`.

8. APPLIED (a-f)
- 8a Search routing: APPLIED — `docs/prd/010-product-scope.md:141` and `docs/prd/080-ui-nsh.md:37` now grep-searcher/grep-regex, not fff-search grep.
- 8b Backend: APPLIED — `docs/README.md:176` GPUI Fast leading Linux/Windows, "Never assume native"; 080:121-122 same; 080:195 GPUI Fast candidate (080:194 native fallback is a parity-gate contingency).
- 8c Unbounded requests: APPLIED — `docs/prd/060-lsp.md:64-66` bounded 512 + newest-wins, consistent with `docs/prd/030-architecture.md:271`.
- 8d additionalTextEdits priority: APPLIED — 060:131-133 and 060:137-138 both P0 via `edit()`; no P1 contradiction at cited locations.
- 8e nucleo-matcher present tense: APPLIED — 030:115/project-structure:69/README:233 now M2-tagged; `docs/prd/110-security.md:77-78` qualified "nucleo-matcher at M2".
- 8f Component vs core wasm: APPLIED — `docs/prd/070-extensions.md:59-63` components-only decided; 070:192-193 core wasm "not the plan" (new ADR required), M4 spike only verifies ergonomics.

BLOCKED: 3 (rust-i18n pin alignment in 3b only; items 1, 5, 8 APPLIED)
