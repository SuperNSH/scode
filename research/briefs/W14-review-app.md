# Brief W14-review — first audit of scode-app (the UI binding surface)

Worktree: `/home/thragg/nsh/scode-wt-w14-app` (branch `opt/w14-app`, off `feat/root-core` HEAD which includes the new `crates/scode-app`).
Scope: **READ-ONLY on code.** Write ONLY `research/notes/W14-review-app.md`. Scratch under `$HOME/cache/w14-app` (never `/tmp`); delete afterwards. Commit only the report on your branch.

## Environment
- `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"`; `export CARGO_TARGET_DIR=$HOME/cache/w14-app-target`; `export TMPDIR=$HOME/cache/tmp`.
- Skills: /home/thragg/nsh/scode/references/hmziqrs-ai/coding/test-quality-audit/SKILL.md, /home/thragg/nsh/scode/references/hmziqrs-ai/languages/rust/rust-fast-path-equivalence/SKILL.md.

## Your assignment: `crates/scode-app` (+ the enabling edits it made in `crates/scode-lsp` and `crates/scode-workspace`: mock_server feature, file-op wrappers, `ops::delete_folder`)

## Standard
The bar is `research/notes/W3-review.md` and the W7 reviews: every claim verified against code with `file:line`, every finding with a reproducer (probe or fuzz counts), a concrete fix, and severity. Run `cargo test -p <crates> --no-fail-fast` (+ `--ignored` where present) and `cargo clippy -p <crates> --all-targets -- -D warnings`; re-run the crates' Divan benches; run `cargo test --workspace --no-fail-fast`.

## Tasks
1. **First independent audit of `crates/scode-app`** — the headless application core the UI binds to. Read `research/notes/W13-app.md`, `research/briefs/W13-app.md`, PRD 030 §2/§4/§6, 040 §5/§9, 060 §4–§9, 090 §6/§10/§11.
2. **Contract audit**: every method in the brief's API list exists, is typed, documented, and does what the PRD says (binding table in W13-app.md: spot-check every row against the test and the code). Verify the Editor-ownership invariant in code (the app never owns text; `apply_edits` returns Editor edits; echo reconciles; `reload_document` recreates the ShadowDoc; undo untouched), staleness (`(DocHandle, Revision)` on every async result; stale dropped, never surfaced), trust gating end to end (untrusted -> no spawn, no auto-save outside workspace, capabilities), `poll_events` semantics (one batch per call, bounded by timeout, coalesced, no event loss when the caller is slow: is the queue bounded? what happens on overflow?).
3. **Concurrency and lifecycle**: single-writer state + tokio runtime + watcher thread + index threads: races on `DocHandle` reuse (stale handles after reload/close), `close_project`/`delete_project` under in-flight requests (cancellation, server shutdown, watcher stop, index drop, temp files, LMDB envs), `App` drop (runtime shutdown, leaked tasks), event ordering (IndexReady vs SessionRestored vs DiagnosticsUpdated), re-entrancy (`poll_events` from inside an event handler is impossible? document).
4. **Differential fuzz** (scratch, >= 5 min): random operation sequences over a tempdir workspace + mock LSP (open/close/save/reload/edit/apply_edits/rename/delete/new_file/trust/revoke/project open-close-delete) with a naive model of expected state (files on disk, open docs, dirty flags, LSP frame log ordering: didOpen before didChange, didClose after close, no frames after project close); assert no panics, no leaked mock processes, no stray temp files, mirror == disk after save, session restore consistent. Conflict flows with the real watcher (external modify/delete while clean/dirty). Stale-result drops with delayed mock replies.
5. **Benches**: re-run `cargo bench -p scode-app`; flag > 20%; measure what W13 marked unverified (full index ready time at 100k; quick_open p95 with >= 100 samples). Whole workspace green (555 at this HEAD). TLC 5/5.

## Report (<= 80 lines) `research/notes/W14-review-app.md`
Verdict PASS / CHANGES NEEDED (PASS means: no critical/high/medium findings; lows listed); claims table for anything you re-verified; findings by severity with `file:line` + reproducer + fix; fuzz numbers; bench table; ranked remaining optimizations (measured prototypes where cheap; estimates labelled); owner notes.
Commit only the report: `git add research/notes/W14-review-app.md && git commit -m "docs(review): W14 app"`. Then `hc send t5g 'w14-app: DONE <verdict> <critical/high/medium/low counts>'`.
Do NOT start subagents.
