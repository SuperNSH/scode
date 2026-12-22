# W30 — fix brief `w51-fix-app`: implement the measured opportunities of ``research/notes/w48-review-app.md` (+ `research/probes/w48-review-app/`), `research/notes/w43-shared-doc-app.md`, `docs/adr/0013-shared-editor-document.md`` in ``crates/scode-app/**`, `crates/scode-index/src/fff_engine.rs` (W48-07 ignore order only), `crates/scode-lsp/src/client.rs` (W48-08 only)`

| | |
|---|---|
| Status | active |
| Owner | orchestrator (terminal t5g) |
| Last updated | 2026-12-16 |
| Depends on | ``research/notes/w48-review-app.md` (+ `research/probes/w48-review-app/`), `research/notes/w43-shared-doc-app.md`, `docs/adr/0013-shared-editor-document.md`` and their probes under `research/probes/w29-*/`, `AGENTS.md`, `docs/project-structure.md`, `research/notes/ROOT-CORE-SUMMARY.md` |

## Context
W29 measured every hot path with probes (numbers in the reports; nothing there is an estimate unless labeled).
You implement exactly the rows listed below **with proof**, in an isolated worktree. This is still the
correctness-first project: a perf change that weakens an invariant is a revert, not a fix.

## Rows
| row | finding (`research/notes/w48-review-app.md`) | fix | must keep / red-first |
|---|---|---|---|
| W48-02 HIGH (first) | shared `resync()` retries a whole-replace through the sink on error, overwriting concurrent editor typing, then marks the destroyed text clean (`state.rs:477-542`) | resync through the sink is allowed only when the source is clean and at the expected revision; on any sink rejection: stop, do not retry, leave the editor text untouched, mark the doc dirty/conflicted (`Conflict{view}` event) and never `mark_saved`; red-first with `attack-shared-resync-retry-preserves-concurrent-typing` (typed text must survive, dirty=true) | editor owns its text (ADR-0013); no data loss |
| W48-01 HIGH | `open_document_shared` over an existing headless doc returns the handle without subscribing — sharing silently never attaches (`project.rs:214-220`) | define and enforce the contract: opening shared over an existing *headless* doc converts it in place (subscribe, `document_edited` → E_CONFLICT from then on) when the source snapshot equals the mirror text, else `E_CONFLICT` with detail; never return a handle that is not shared; red-first with `attack-shared-open-over-{editable,readonly}-headless-attaches` | W43 API contract; RO docs stay RO |
| W48-03 MEDIUM | watcher/settle resync errors swallowed (`poll.rs:81-84`, `:559`) → stale mirror, `Clean`, no event | on resync Err: `external_write_observed(hash, mtime)` + emit `Conflict` (or `DocumentReloaded` failure path) — never silent staleness; red-first with `attack-shared-watcher-sink-rejection-surfaces-conflict` | w29-uiready §3 watcher contract |
| W48-05 MEDIUM | shared resync feeds LF-normalized `decode().text` through the sink → editor's CRLF buffer rewritten to LF (`encoding.rs:886`, `poll.rs:63`, `:551-561`, `gaps.rs:537-568`) | resync/reopen must feed the editor the decoded text with its original line endings (decode without EOL normalization for the sink path, or re-expand with the dominant EOL); red-first with `attack-shared-reopen-guessed-utf16le-keeps-bytes` and `attack-shared-watcher-resync-keeps-editor-crlf-text` | editor owns its text; CRLF preserved |
| W48-04 MEDIUM | shared open of a nonexistent file hard-codes `Eol::Lf`, discarding the editor buffer's EOL (`project.rs:250-257`) | take `eol`/`dominant_eol` from the decoded text in the `!existed` branch; red-first with `attack-shared-nonexistent-crlf-open-save-keeps-crlf-bytes` | CRLF across open/save |
| W48-06 MEDIUM | detached RO watcher installs on a thread with no post-install reconciliation → external change between RO open and registration is lost (`intel.rs:806-826`) | after registration, reconcile from disk (hash/mtime vs mirror) and surface `Conflict`/`DocumentReloaded` as for rooted docs; red-first with `attack-detached-ro-external-change-surfaces-conflict` | no lost events |
| W48-07 MEDIUM | `.git/info/exclude` added last wins over `.gitignore` negations — inverted vs git (`fff_engine.rs:1037-1053`) | git precedence: exclude (lowest) → `.gitignore` → `.ignore` (highest) in both builders; red-first with `attack-list-dir-gitignore-negation-beats-info-exclude` | explorer == git |
| W48-08 LOW | `Client::rename`'s internal prepare ignores bare `false` / `defaultBehavior:false` and sends the rename anyway (`client.rs:2188-2226`) | reuse `decode_prepare_rename`; a not-renameable answer stops the rename with `E_LSP`; red-first with `prepfalse-rename` (no rename frame sent) | W45-L01 contract |