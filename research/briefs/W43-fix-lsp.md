# W30 — fix brief `w43-fix-lsp`: implement the measured opportunities of ``research/notes/w39-review-lsp.md` (+ `research/probes/w39-review-lsp/`), `research/notes/w38-fix-lsp.md`` in ``crates/scode-lsp/**``

| | |
|---|---|
| Status | active |
| Owner | orchestrator (terminal t5g) |
| Last updated | 2026-12-16 |
| Depends on | ``research/notes/w39-review-lsp.md` (+ `research/probes/w39-review-lsp/`), `research/notes/w38-fix-lsp.md`` and their probes under `research/probes/w29-*/`, `AGENTS.md`, `docs/project-structure.md`, `research/notes/ROOT-CORE-SUMMARY.md` |

## Context
W29 measured every hot path with probes (numbers in the reports; nothing there is an estimate unless labeled).
You implement exactly the rows listed below **with proof**, in an isolated worktree. This is still the
correctness-first project: a perf change that weakens an invariant is a revert, not a fix.

## Rows| row | finding (`research/notes/w39-review-lsp.md`) | fix | must keep / red-first |
|---|---|---|---|
| R1 | W39-01 MEDIUM — `ClientFileOps` (`file_ops()`, `client.rs:2492-2513`) looks up `uri_map` verbatim: alias spellings miss the open-doc entry; `version_of`/`read_text` fall through to disk and `write_text`'s open-document guard is bypassed | canonicalize the caller URI at every `ClientFileOps` entry (same helper as W38 R5); unparseable → the existing disk/NotFound behaviour; red-first with the `fileopsalias` probe (write to an open doc through any alias must be refused exactly as the canonical spelling) | open-document write guard; file-ops tests |
| R2 | W39-02 LOW — `DiagnosticsStore::generation(server_id, uri)` not canonicalized (`server.rs:431`) | canonicalize like the other store entry points; red-first with the `diaggen` probe | arrival generations |
| R3 | W39-03 MEDIUM — `w38_r1_close_rename_watchdog_no_deadlock` is the only heavy test in `w30_regressions.rs` without `serial()`; its hammer threads inflate `o1`'s switch count past the bound | take `serial()` in `w38_r1` (and audit every test in the file: any test that spawns threads takes the guard); 5 crate runs green | no flaky assertions |