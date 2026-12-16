# W30 — fix brief `w46-fix-app`: implement the measured opportunities of ``research/notes/w45-review-app.md` + `research/notes/w45-review-lsp.md` (+ their probes), `research/notes/w43-shared-doc-app.md`` in ``crates/scode-app/**`, `crates/scode-workspace/src/encoding.rs` (W45-03 only), `crates/scode-index/src/fff_engine.rs` (W45-04 matcher only), `crates/scode-lsp/src/client.rs` (W45-L01 only)`

| | |
|---|---|
| Status | active |
| Owner | orchestrator (terminal t5g) |
| Last updated | 2026-12-16 |
| Depends on | ``research/notes/w45-review-app.md` + `research/notes/w45-review-lsp.md` (+ their probes), `research/notes/w43-shared-doc-app.md`` and their probes under `research/probes/w29-*/`, `AGENTS.md`, `docs/project-structure.md`, `research/notes/ROOT-CORE-SUMMARY.md` |

## Context
W29 measured every hot path with probes (numbers in the reports; nothing there is an estimate unless labeled).
You implement exactly the rows listed below **with proof**, in an isolated worktree. This is still the
correctness-first project: a perf change that weakens an invariant is a revert, not a fix.

## Rows
| row | finding | fix | must keep / red-first |
|---|---|---|---|
| W45-01 HIGH | read-only doc `reload_document`/`revert_document`/`resolve_conflict(Reload)` recreates an EDITABLE entry (close cleared the path set in W44-05; reopen derives `read_only=false`) → save overwrites, incl. outside-root RO files (`project.rs:1615-1642`, `:216`) | read-only is a property of the *document entry* that survives reload/revert/reload-arm (carried into the recreated entry), not only of the path set; red-first with `attack-ro-reload-outside-doc-stays-readonly` (and the revert + Reload arms) | W40-03/04/05 contracts; outside-root files never writable |
| W45-02 MEDIUM | `rename_file` repath moves `entry.path` but not `readonly_paths` (`project.rs:1367`, `poll.rs:164-166`): renamed RO doc keeps the flag on a path it no longer has; close removes the wrong path; the old path leaks RO | store read-only on the entry (see above) and keep the path set derived from entries; red-first with `attack-ro-rename-then-close-clears-old-path-flag` | same |
| W45-03 MEDIUM | `reopen_with_encoding(Guessed)` discards the detected concrete encoding: UTF-16LE-BOM CRLF file saved back as UTF-8+BOM (`gaps.rs:527-536`, `:564-565`, `encoding.rs:966-985`) | `Guessed` must resolve to the concrete detected encoding (with BOM) and store that; red-first with `attack-eol-reopen-guessed-utf16le-keeps-crlf-bytes` (bytes unchanged) | W12 encoding fuzz |
| W45-04 MEDIUM | `list_dir` applies root ignore rules only; nested `.gitignore` not applied (`gaps.rs:244-260`; `fff_engine.rs:784-790`, `:976-982`) | build the matcher with nested gitignores (the index walker's rules) — expose the index's per-directory ignore matcher or build from the ignore crate's stack; red-first with `attack-list-dir-nested-gitignore-in-subdir-applies` | explorer == index |
| W45-05 MEDIUM | external delete of a clean doc: conflict view `Clean` vs model `DeletedOnDisk` (fuzz trial 19; pre-existing) | find the path where the DeletedOnDisk view is lost for a clean doc (watcher delete → conflict view) and fix it; red-first with a focused test reproducing trial 19's op sequence | conflict contract (w29-uiready §3) |
| W45-06 LOW | poll-wake discrimination is Linux-only (`cfg(target_os = "linux")`) | make the test discriminate on every platform (count hub wake-ups via the hub's own counter instead of `/proc`), or label it Linux-only and add a platform-neutral assertion | proof valid on macOS too |
| W45-L01 LOW (lsp) | `prepare_rename` cannot decode the spec's bare-boolean result (`false` → Parse error; `{"defaultBehavior":false}` → `Ok(None)` fallback at a position the server declared not renameable) (`client.rs:2142`, `:2152`) | decode `true`/`false` per the spec: `false` → a distinct "not renameable" outcome the app surfaces as `E_LSP`/empty range with detail (no local fallback); red-first with the reviewer's `prepfalse` probe | prepare-rename contract (W32 G17) |