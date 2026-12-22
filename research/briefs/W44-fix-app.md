# W30 — fix brief `w44-fix-app`: implement the measured opportunities of ``research/notes/w40-review-app.md` (+ `research/probes/w40-review-app/`), the W31/W31b/W32a/W32b notes it audited` in ``crates/scode-app/**`, `crates/scode-workspace/src/trust.rs` (W40-02 only), `crates/scode-index/src/fff_engine.rs` (W40-07 ignore set only)`

| | |
|---|---|
| Status | active |
| Owner | orchestrator (terminal t5g) |
| Last updated | 2026-12-16 |
| Depends on | ``research/notes/w40-review-app.md` (+ `research/probes/w40-review-app/`), the W31/W31b/W32a/W32b notes it audited` and their probes under `research/probes/w29-*/`, `AGENTS.md`, `docs/project-structure.md`, `research/notes/ROOT-CORE-SUMMARY.md` |

## Context
W29 measured every hot path with probes (numbers in the reports; nothing there is an estimate unless labeled).
You implement exactly the rows listed below **with proof**, in an isolated worktree. This is still the
correctness-first project: a perf change that weakens an invariant is a revert, not a fix.

## Rows
| row | finding (`research/notes/w40-review-app.md`) | fix | must keep / red-first |
|---|---|---|---|
| W40-01 CRITICAL | `update_settings(lsp_enabled=true)` calls `trust(root,false)` for every non-detached project — grants + persists trust (`intel.rs:290-303` via `project.rs:944-956`) | never grant trust from a settings change: attach clients only to projects that are *already* live-trusted; the UI re-trusts explicitly; red-first with `settings-lsp-enabled-true-does-not-grant-trust` and `settings-true-after-revoke-does-not-retrust` | trust is granted only by an explicit decision (`project.rs:407-422`); fail-closed |
| W40-02 HIGH | `trust_state` collapses an explicit Untrusted decision (open `Untrusted`/`revoke`) with no trusted ancestor to `Undecided` (`gaps.rs:865-884`, `trust.rs:253-264`) | return `Untrusted` when the longest-prefix decision is an explicit untrusted one; `Undecided` only when no decision exists on the path; red-first with `trust_state-after-explicit-untrusted-open` and `trust_state-after-revoke` | UI must not re-prompt after an explicit refusal |
| W40-03 HIGH | `save_as` has no `read_only` gate (`gaps.rs:348-478`): a read-only detached doc overwrites/creates files | `E_PERMISSION` at the top of `save_as` for read-only docs; red-first `readonly-save-as-refused` | RO buffer unsaveable (W32 G20) |
| W40-04 HIGH | `open_document_read_only` on an already-open editable doc flips the shared entry to read-only (`intel.rs:778-781`) | an RO open of an already-open doc returns the existing handle unchanged (never mutates the editable doc); red-first `ro-open-does-not-mutate-editable-doc` | per-open mode |
| W40-05 HIGH | `readonly_paths` is insert-only: close + normal reopen stays read-only forever (`state.rs:287`, `project.rs:176/201-219`) | `read_only` is a per-open property: remove the path from `readonly_paths` when the last doc for it closes (or store the flag on the entry only); red-first `ro-flag-clears-after-close-and-normal-reopen` | per-open mode |
| W40-06 HIGH | `reopen_with_encoding` computes EOL on CRLF-normalized text and overwrites the stored EOL → next save rewrites the file with LF (`gaps.rs:152`, `:517-519`, `:546-547`) | compute EOL views on the raw decoded text before normalization (return both from `decode_as_encoding`); red-first `reopen-utf8-keeps-crlf-eol` (bytes unchanged after reopen+save) | normal open preserves EOL; W12 encoding fuzz stays green |
| W40-07 MEDIUM | `list_dir(use_ignore_rules=true)` uses default ignores only — project `.gitignore` and settings `files.exclude` not applied (`gaps.rs:207`) | build the ignore set from settings excludes + the project's `.gitignore` (the index's parser); red-first `list-dir-respects-gitignore` | explorer agrees with the index |
| W40-08 MEDIUM | `set_language` assigns before validation; error path sets `None`, discarding the previous override (`intel.rs:446`, `:459-462`) | validate before mutating; on error keep the previous override; red-first `set-language-unknown-keeps-previous-override` | G16 contract |
| W40-09 MEDIUM | `set_tab_state` stores `language_override` unvalidated; restore applies unknown ids (`gaps.rs:783-800`, `project.rs:755-765`, `intel.rs:869-872`) | validate in `set_tab_state` (`E_PARSE`); restore drops unknown overrides and keeps the detected language; guard `apply_language_override_locked`; red-first `restore-does-not-apply-unvalidated-tab-override` | session restore fidelity |
| W40-10 HIGH | `close_project` drops pending `SearchStream`s without a terminal `SearchRows{done}` (`project.rs:884`, `poll.rs:688-713`, `state.rs:237-241`) | on close: cancel the project's search tokens and emit (or retain until drained) the terminal `done` row for each registered search; red-first `close-project-delivers-streamed-terminal-done` | event contract: no lost terminal event |
| W40-11 MEDIUM | `w31_poll_events_wakes_on_hub_push` passes on the W31 parent — void proof | make it discriminate (count wake-ups: polling parent ≥ N, condvar HEAD ≤ 2) or relabel it characterization; keep `w31_o4` as the A-O4 proof | red on the W31 first parent |
