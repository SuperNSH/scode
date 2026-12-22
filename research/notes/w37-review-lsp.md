# W37 — final re-audit of scode-lsp after W36 (W35-01..04 closure + W36 attack)

| | |
|---|---|
| Status | complete |
| Owner | w37-review-lsp agent for orchestrator (t5g) |
| Last updated | 2026-12-15 |
| Depends on | research/notes/w35-review-lsp-doc.md, research/notes/w36-fix-lsp.md, research/notes/w34-fix-lsp.md, ROOT-CORE-SUMMARY.md §12, probes under research/probes/w35-review-lsp-doc/ and research/probes/w37-review-lsp/ |

**Verdict: CHANGES NEEDED** — 0 critical / 2 high / 2 medium / 1 low. W35-01..03 verified closed in merge 9c702de; W35-04 proof void (W37-04); deterministic W36 fixes hold, their concurrency neighbourhood does not. Audited merge 9c702de at HEAD e24df4d (docs-only atop; lsp crate byte-identical to merge).

## Findings

| id | sev | crate | file:line | what | reproducer (observed) | invariant | proposed fix |
|---|---|---|---|---|---|---|---|
| W37-01 | HIGH | scode-lsp | sync.rs:696-698 vs 671-679, 643-651 | did_close holds the docs guard (match-scrutinee temporary lives across arms) while locking uri_index — inverse of the stated lock order (sync.rs:201-202 "uri_index before docs, never nested the other way") that rename_uri/validate_rename_uri take; concurrent close+rename deadlocks both threads (pre-W30 code eb6e303c/b72ab60d, missed across waves) | probe deadlock (4 rename + 4 open/close threads, sync-level): ops=490 at 5s, delta=0 next 5s, "SUSPECT stall" exit 3, no panics (research/probes/w37-review-lsp/deadlock.txt) | documented lock order; no hang/lost wake-up on close+rename | scope-limit the removal (let removed = { self.docs.lock().remove(doc) };) so the guard drops before uri_index.lock(); audit other scrutinee-temporary locks |
| W37-02 | HIGH | scode-lsp | client.rs:2238-2290 (validate :2258, notify :2269, rename_uri :2284) | did_rename_files takes no flush_lock (open :1053, did_change :1106, flush :521, close :1204 all do): validate-to-notify-to-repoint is non-atomic vs flush/open/close — a flushed peek under the old URI can send after didRenameFiles, and a post-notify rename_uri Err (target opened mid-loop) leaves servers already notified (W35-01 narrowed to a race, not closed) | probe renamerace2 (edit+flush thread vs rename-toggle thread, 20s): edits=40814 renames_ok=20179 violations=367 stale-URI didChanges on the mock wire, first at record line 130 (didChange race1.rs v79 after rename to race2.rs) (renamerace2.txt) | mirror == server text; every didChange carries the URI the server currently holds | hold flush_lock across the whole did_rename_files body (validate, notify, rename_uri, uri_map) |
| W37-03 | MEDIUM | scode-lsp | sync.rs:254-288 (insert :288), commit lookup sync.rs:223/:525 | did_open has no canonical-URI conflict check (rename_uri does): two DocIds open the same canonical URI, uri_index keeps only the second; closing the first removes the second's index entry and its commits silently drop (pending never drains, flush_due re-emits the same version forever) | probe collision: openA("file:///my file.rs")=Ok + openB("file:///my%20file.rs")=Ok same canonical; closeA Ok; B edit2 flush_due v3, commit_flush then pendingB stays 1, flush_due re-emits v3 (collision.txt) | uri_index is the inverse of docs.uri; a successful flush commit must land | E_CONFLICT in did_open when the canonical URI is held by another DocId (uri_index check in stated lock order before insert) |
| W37-04 | MEDIUM | scode-lsp | tests/w30_regressions.rs:373 | o7 proof void post-W36: ratio assertion dropped entirely (W35 proposed median >=1.00), ceiling-only (250µs release) passes pre-fix code (~80µs checked chain) — a fast-path revert is undetectable; brief criterion "red on first parent" fails by construction | red-proof run: HEAD test file on c1f4b5d --release: o7_large_frame_read_time_min ok on base AND HEAD 19/19 release (red-base.txt) | regression proof must discriminate pre/post fix | median-of-rounds ratio >=1.00 (W35-04 form) or owner-signed ceiling-only budget in 060 §9 |
| W37-05 | LOW | scode-lsp | client.rs:1274-1296; server.rs:346-443 | public diagnostics(uri)/has_diagnostics/diagnostics_generation/diagnostics_debounced pass the caller URI verbatim to the verbatim-keyed DiagnosticsStore (keys are server-sent canonical strings): non-canonical caller spellings miss silently (empty vec / generation 0) — the lookup half of W35-02 left behind | probe diaglookup: publish(canonical) accepted; snapshot(canonical)=1, snapshot("file:///my file.rs")=0, snapshot("FILE:///...")=0, uri_generation 1 vs 0 (diaglookup.txt) | one canonical URI form at every client boundary (W36 claim) | canonical_or_verbatim_uri() at the four lookup entry points (same fallback as did_rename_files old-key) |

## Closure of W35-01..04 (probes re-run on HEAD; tests red on 9c702de^1=c1f4b5d)

- W35-01 VERIFIED (deterministic path): probe renameconflict A-to-held-B = Err(E_CONFLICT "uri file:///cb.rs already open as doc:9702"), no didRenameFiles on wire, A flush Ok(1)/ca v3 and B flush Ok(1)/cb v2 both sent; test red on base. Race residue is W37-02.
- W35-02 VERIFIED: probe canonical — didOpen/didChange/didClose all carry file:///my%20file.rs, file:///b.rs, file:///UP.rs (space/dotdot/scheme-case inputs); sync + client tests red on base.
- W35-03 VERIFIED: probe rename — rename_uri("not a uri") Err(E_LSP, detail=parse error), uri_of unchanged, flush on original URI; space rename stores %20. Probe renameclient — Err E_LSP pre-notify, no didRenameFiles record, flush Ok(1) original. Both tests red on base.
- W35-04 NOT VERIFIED as a proof (flake gone, discrimination gone): o7 green on base and HEAD release — see W37-04.

## Invariants attacked (probes: research/probes/w37-review-lsp/probe/, scenarios named)

- Rename vs flush/open/close concurrency: W37-02 (367 wire violations). Close vs rename lock inversion: W37-01 (stall). Neither needs a server fault — the async flush timer (schedule_flush_timer) reaches W37-02 in normal app use.
- Alias matrix at did_rename_files old-key (probe aliasold): localhost, /x/../, FILE://, space-form old spellings and space-form new target all resolve canonical and repoint (didChange carries dest). %2e-form alias misses the lookup symmetrically on client and any Url-parsing server (mirror stays, both sides consistent) — no finding.
- Closed-file rename onto a held URI (probe closedheld): Ok(true) + notified, mirror untouched — the documented closed-file notification path (validate only guards the repoint), no finding. will_rename_files space vs canonical forms return identical plans (probe willalias2, in-workspace URIs; response URIs are Url-typed) — no finding.
- Positions/SWAR/CR/frame untouched by the merge (diff 9c702de^1..9c702de touches only client.rs/sync.rs/tests; scode-doc diff empty) — W35 results stand. Beyond-row changes reviewed: parse validation now runs even with no open doc/server (disclosed W36), old-key canonical fallback (benign, probed), did_open E_LSP precedes DocId E_CONFLICT (pre-existing W34).

## Red-proof results (HEAD test file copied into c1f4b5d worktree, --release; see red-base.txt)

- w36_did_open_normalizes_parseable_uri RED base ("did_open returned verbatim uri file:///my file.rs") / green HEAD. w36_client_open_change_close_use_canonical_uri RED base (same at open_document:819).
- w36_rename_uri_rejects_invalid_and_normalizes RED base ("rename_uri accepted an invalid new uri: ()"). w36_client_rename_to_invalid_uri_fails_before_notifying RED base ("accepted an invalid new uri: true").
- w36_client_rename_to_held_uri_fails_and_both_docs_keep_syncing RED base ("reported success renaming A onto held uri B: true"). All other 14 tests green on base (W30/W34 behaviour present).
- o7 green on BOTH base and HEAD (19/19 release at HEAD) — W37-04. (First base attempt false-greened via shared-target mtime reuse from the main checkout; valid run forced by touching base sources, recorded in red-base.txt.)

## Guards (load 1.1-6.6 during runs; HEAD e24df4d, lsp crate = 9c702de)

- Crate debug --all-targets: 118 passed + 1 ignored (62+3+33+19+1). Release --ignored: real rust-analyzer 1 passed (4.20s). Release w30_regressions: 19/19.
- Fuzz: c1_multi_edit_text_oracle PROPTEST_CASES=12000000 --release: 148.24s, 0 failures.
- Workspace debug --no-fail-fast: 734 passed / 0 failed / 5 ignored (expected HEAD total). Clippy --workspace -D warnings exit 0 (only known unused-dep manifest warning); fmt --check exit 0. TLC not run: grep of specs/tla/LspSync.tla shows no canonical/URI/rename action affected (0 hits), same call as W33/W35.

## Re-measured numbers (W29 probe rebuilt in research/probes/w37-review-lsp/w29probe/; load 6.56 at start)

- didchange_current_1mb p50 224.5µs / min 216.9µs (W36 note 238.9/230.2, W35 rerun 240.6/220.1) reproduces, no regression. idle_real_client 3 switches/10s exact (note 3/10s).
- Probe-copy fix required: W31b by-value convert_diagnostics broke the W29 copy (params.clone() at w29probe/src/main.rs:515, diag_convert bench only); a stale prebuilt binary from the shared target was discarded and rebuilt before measuring.

## For the owner

1. Fix W37-01 (one scoped block in did_close) and W37-02 (flush_lock in did_rename_files) before relying on concurrent close/rename or rename-while-typing: both are silent-hang/corruption class in code the app already calls from multiple threads/timers (app callers unwrap_or(false) at project.rs:1196/poll.rs:189).
2. Add the did_open canonical-URI conflict guard (W37-03) — symmetric with rename_uri; until then two spellings of one file silently break flush commits for the survivor.
3. Decide W37-04 in 060 §9: reinstate a median ratio >=1.00 o7 proof or accept ceiling-only in writing (current shipped text claims a budget the test no longer discriminates).
4. W37-05 is a one-line canonicalization at the diagnostics lookup entry points; app traffic (path_to_file_uri) is unaffected today.
5. Scratch base worktree $HOME/cache/w37-lsp-base removed; sibling untracked research/notes/w35-review-syntax-ws-search.md untouched.
