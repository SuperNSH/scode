# W16-review — re-check of scode-app after the W15 fix wave
| Status | Done — **CHANGES NEEDED** (0 critical / 1 high / 2 medium / 6 low) |
| Owner | W16-review-app agent |
| Last updated | 2026-12-15 |
| Depends on | `research/notes/W14-review-app.md`, `research/notes/W15-fix-app.md`, `research/briefs/W16-review-app.md` |
Method/env: `TMPDIR=$HOME/cache/tmp`, `CARGO_TARGET_DIR=$HOME/cache/w14-app-target`; read app/lsp/ws sources + W15 tests; reran suites/probes/fuzz/benches in scratch crate under `$HOME/cache/w14-app` (deleted after); no code changed. Suites: `cargo test -p scode-app -p scode-lsp -p scode-workspace` PASS (app 2+34, lsp 59+3+33, ws 104; 2 ignored real-server PASS with `-- --ignored`); 5× `-- --test-threads=32` all PASS; clippy `-p` 3 crates `--all-targets -D warnings` clean; `cargo fmt --check` clean; workspace **605 passed / 0 failed / 4 ignored**; TLC **5/5**.
## Claims re-verified (W14 findings in merged code)
| Finding | Verdict | Evidence (file:line / test) |
|---|---|---|
| H1 revoke stops LSP | WEAK | Exact-root fixed: `project.rs:696` takes client+cancel, live gate `features.rs:605`, test `w15_h1…` passes. Nested/attach gaps → W16-H1 below. |
| H2 reload keeps buffer | WEAK | Missing-file case fixed + test `w15_h2…`; pre-read result discarded `project.rs:1189`, re-read in open `project.rs:78` → W16-M2. |
| H3 folder rename/delete descendants | VERIFIED | Prefix re-path app `project.rs:902`, watcher `poll.rs:40`, delete closes descendants `project.rs:991`; tests `w15_h3…`×2 incl. save-at-new-path. |
| M1 PendingRequest one-shot | VERIFIED | Cached result `types.rs:455-575`; test repeats try/wait/try with same items. |
| M2 rename partial apply masked | WEAK | Inverse rollback `features.rs:290-378`, test text restored + `Completed(Error)`. Same path breaks cancel/stale cases → W16-M1/L1. |
| M3 didRename repoints unconditionally | VERIFIED | Sent-gated repoint `client.rs:2227`; test fallback didClose carries OLD uri (frame log). |
| M4 sync rename_uri corrupts on conflict | VERIFIED | Validate-before-mutate `sync.rs:624`; unit test state unchanged on conflict. |
| M5 lossy unsavable/invisible | VERIFIED | `types.rs:126-136` lossy/bom/consented, consent save `project.rs:1133`; test E_ENCODING→U+FFFD→cleared. |
| M6 open blocks on watch under lock | VERIFIED* | Placeholder+installer publish-before-watch `project.rs:340-404`; pair test passes; open-return p50 4.3ms direct. *First-rows budget → W16-L6. |
| M7 search holds lock whole scan | VERIFIED | Snapshot Arc+drop lock `search.rs:217`; test poll <300ms during scan. Flip side → W16-L4. |
| L1 IndexReady pair coalesced | VERIFIED | Both emitted `poll.rs:278-313`; probe partial<complete 10/10, Session first 10/10 (6k-tree). |
| L2 file-op notifications incomplete | VERIFIED | `client.rs:2237` didCreate from `project.rs:786,803`; delete-closed notify `project.rs:982`; frame tests pass. |
| L3 save_all rewrites clean | VERIFIED* | Dirty-only filter `project.rs:1152`. *Test asserts report only (no mtime check). |
| L4 diagnostics poll-only | VERIFIED | Live client read `features.rs:573`; test without any poll passes. |
| L5 hub overflow silent + cancel leak | WEAK | Dropped queue `types.rs:589-620` → StaleDropped `poll.rs:207`; unit covers 4097 only → W16-L5. |
| L6 KeepMine consent invisible | VERIFIED | View Clean when consented `save.rs:276` + `DocumentInfo.consented`; app+ws tests. |
| L7 silent open/trust failures | PARTIAL (stands) | Installer failures → RescanNeeded `project.rs:418,431`, live caps `:752`. Left: client-start `.ok()` silent `project.rs:447`, `trust()` swallows start error. |
| L8 plan lookup cross-project | VERIFIED | Project-scoped find `features.rs:160`; nested-projects test deterministic. |
| L9 poll timeout soft / 3ms loop | PARTIAL (stands) | 256-event cap `poll.rs:337`, generation-first `:427`. Left: 3ms loop `:464`, lock-held reads `:18`. |
| L10 format no rev recheck | WEAK | Rechecks `features.rs:855,943` cover stale-edit; cancel-after-apply window → W16-M1. |
| L11 bench TLS teardown panics | VERIFIED | Drop takes runtime + `shutdown_timeout` `lib.rs:213-240`; benches use inputs, no TLS; drop/TLS probes clean. |
| L12 composite ops release lock | DEFERRED (stands) | Multi-phase remains (close `project.rs:513`, rename `:812`, delete_project `:611`); close-gap probe 0/16, fuzz clean — deferral justified at current bridge concurrency. |
## Findings
### HIGH (1)
W16-H1 Revocation bypassable via nested projects; client attach races revocation. `revoke_trust` matches exact root only (`project.rs:707`) and `lsp_for` trusts cached `proj.trusted` (`features.rs:605`); parent-grant children keep `trusted=true`+client. Probe P4 (parent trusted, nested opened via parent grant, revoke parent): `caps(parent).lsp=false`, `caps(nested).lsp=true`, parent completion refused Permission, **nested completion issued and Ok**. Attach race: open attaches client with no recheck (`project.rs:454`, snapshot at `:447`), `trust()` sets `trusted=true` unconditionally (`:662`); widened-race probe: 8/40 trials sent didOpen/didChange after revoke with `caps.lsp=false` (client-use sites check presence only: `lib.rs:310`, `project.rs:786`). Fix: gate all client use on live `trust.is_trusted(proj.root)` (or clear/cancel/shutdown every project at/under revoked root); recheck trust under lock at attach, shutdown dropped client.
### MEDIUM (2)
W16-M1 Cancel/revoke landing during apply still mutates, then reports Cancelled. Format (`features.rs:958-990`) and rename (`:858-902`) compute `effective_rev` while Ok (`:969/:876`), apply, then convert Ok→Err(Cancelled) with no rollback. Lock-widened probes: P1 cancel 8/8 and P1b revoke 5/6 — `wait=Err(Cancelled)`, `poll=CompletedError(Cancelled)`, mirror text changed (rename also writes closed files). Editor never receives edits → mirror/Editor divergence. Fix: cancel only gates pre-apply; once applied deliver Ok (or inverse-rollback incl. disk writes before converting).
W16-M2 Reload still loses buffer if second read fails. `project.rs:1189` reads then discards bytes, closes (`:1190`), `open_document_locked` re-reads (`:78`). Fault-FS probe P3 (fail 2nd read): reload Err, `document` gone, buffer lost (reads=2). Real-world window is an external delete/change between reads under one lock hold. Fix: build replacement from first-read bytes and swap atomically, or restore old entry on open failure.
### LOW (6)
W16-L1 Stale server errors pinned to current rev → `Completed(Error)` instead of `StaleDropped` after user edit (`features.rs:876,969` pin all non-Cancelled errors; contract `types.rs:328`). Probe P2 (delayed-error mock): control CompletedError ✓, edited-in-flight also CompletedError(Lsp). Fix: pin only apply-phase errors; server-phase keeps issue rev.
W16-L2 Watcher rename re-paths docs but never persists session (`poll.rs:40-95` vs app rename `project.rs:972`). Probe P6: external `sub→sub2` re-pathed doc, session still old path, fresh-App reopen tabs=[] (tab lost). Fix: `persist_session_locked` after watcher re-path.
W16-L3 External writes between IndexReady-complete and watcher install are permanently missed (installer publishes index `project.rs:382` before `index.watch()`/Watcher `~:401`; no install-time reconciliation). Probe P11: write at complete+0ms missed 10/10 (3s poll), +50ms 0/10; fuzz 2× CLEAN_TEXT_DISK_MISMATCH consistent. Dirty-doc risk: missed conflict → silent overwrite on save. Fix: reconcile open docs (hash vs file_state) right after watcher install.
W16-L4 Search snapshot outlives project: close during scan → search returns Ok after close (snapshot `search.rs:217`). Probe P8 3/3: close 2ms, search Ok(300) after. Fix: recheck handle open before returning results.
W16-L5 Hub dropped-queue evicts silently past its own 4096 bound (`types.rs:610-614`); L5 fix surfaces only first-level overflow. Fix: counter/flag surfaced on drain. (Code evidence; unit test covers 4097 only.)
W16-L6 First-rows ≤100ms budget not reproduced fresh-storage: direct 100k open→first p50 346ms p95 1006ms (n=12, load 3–7; rerun p50 493ms), first==complete same batch 12/12 — vs W15 claim 46.7ms. Flagged >20% regression; confounds: load + unspecified W15 storage warmth (Divan warm-storage bench: 29.26ms median PASS). Fix owner call: define fresh-vs-warm budget method; consider publishing index before supplement walk.
## Fuzz (scratch differential, naive disk/open/dirty/conflict/session/frame model; delayed stock mock)
Trusted 170s: 14 seqs/961 ops. Untrusted 170s: 14 seqs/927 ops. Total 340s, 28 seqs, 1,888 ops, 0 panics. Violations: CLEAN_TEXT_DISK_MISMATCH ×1/mode → W16-L3 window (P11). Zero: TRUST_REVOKE_OPEN (sequential), RELOAD_DELETED_LOST, PATH_MISMATCH, DOC_LOST, SESSION_FINAL, SAVEALL_CLEAN_REWRITE, MUTATED_BUT_STALE/CANCELLED (sequential timing), STALE_SURFACED, frame order/version (best-effort; taints on didRenameFiles, resets on initialize).
## Benches (Divan rerun release; W15 medians in parens; load 0.4–7 spikes)
| Bench | Median | Budget | Verdict |
|---|---|---|---|
| edit_echo_overhead_1mb | 1.224ms (1.191ms) | ≤2ms | PASS |
| facade_roundtrip_completion | 186.7µs (199.9µs) | ≤5ms | PASS |
| find_in_document_1mb_regex | 547µs (604.1µs) | ≤20ms | PASS |
| highlight_after_typing_1k | 1.075ms (1.200ms) | ≤2ms | PASS |
| open_document_10mb | 54.79ms run1 / 40.51ms rerun (44.91ms) | ≤150ms | PASS (rerun −10%; run1 load noise) |
| open_project_100k_to_first_rows (Divan, warm storage, excl. open) | 29.26ms (63.15ms; slowest 2.64s outlier) | ≤100ms | PASS* method-limited |
| quick_open_100k | 32ms median (28.5ms; slowest 69.6ms) | p95 ≤50ms | PASS by median; p95 not in Divan summary |
| save_document_1mb | 11.63ms (10.74ms) | ≤20ms | PASS |
Direct 100k (fresh storage/sample, n=12): open-return p50 4.33ms/p95 20.01ms (W15 2.3ms median); open→first p50 346ms/p95 1006ms; open→complete p50 346ms (W15 claim 46.7ms/313.8ms) → W16-L6. No other bench regressed >20% (open_document rerun confirms noise).
## Ranked remaining optimizations (probes above are the measurements; rest labelled estimates)
1. Watcher-install reconciliation pass (W16-L3 fix): O(open docs) hash checks at install — est. <1ms/project, removes permanent-miss class. (estimate)
2. Publish index before synchronous supplement/pre-count walk so partial rows stream during scan (W16-L6): measured publish-after-walk ≈300ms of the 346ms (code-evident `fff_engine.rs:335` pre-count before picker). (estimate)
3. Channel-driven poll wait replacing 3ms loop + lock-held watcher reads (L9 remainder, `poll.rs:464,18`): est. idle-CPU only, unmeasured.
4. Post-apply cancel delivers Ok instead of rollback machinery (W16-M1 fix): zero added cost, removes divergence.
## Owner notes
- Until W16-H1 fixed: bridge must not open nested projects relying on parent grants, and must revoke child roots explicitly; after fix, gate on live store trust everywhere.
- Escaped-defect test gaps (test-quality): W15 H1 test lacked nested/in-flight cases (→W16-H1), L5 unit lacked second-overflow (→W16-L5), M6 test accepts same-batch pair (timing unasserted, cf. W16-L6). Add those cases with fixes.
- W15 owner items stand unchanged (SaveWatch `consented` view semantics, Reload-refusal TLA line, lossy API lines in PRD 090; DiagnosticsUpdated arrival-vs-change and session cursor persistence undecided).
- `apply_code_action` still returns no edits (unchanged from W14/W15; bridge executes commands itself).