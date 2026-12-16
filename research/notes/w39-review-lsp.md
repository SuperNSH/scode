# W39 — final re-audit of scode-lsp after W38 (W37-01..05 closure + W38 attack)

| | |
|---|---|
| Status | complete |
| Owner | w39-review-lsp agent for orchestrator (t5g) |
| Last updated | 2026-12-16 |
| Depends on | research/notes/w37-review-lsp.md, research/notes/w38-fix-lsp.md, research/notes/w35-review-lsp-doc.md, research/notes/w36-fix-lsp.md, ROOT-CORE-SUMMARY.md §12, probes under research/probes/w37-review-lsp/ and research/probes/w39-review-lsp/ |

**Verdict: CHANGES NEEDED** — 0 critical / 0 high / 2 medium / 1 low. W37-01..04 verified closed in merge 3884a9d; W37-05 verified for the named lookups with two canonical residues (W39-01/02). Audited HEAD 2de08c5 (docs-only atop 3884a9d; lsp crate = merge).

## Findings

| id | sev | crate | file:line | what | reproducer (observed) | invariant | proposed fix |
|---|---|---|---|---|---|---|---|
| W39-01 | MEDIUM | scode-lsp | client.rs:2492,2500,2512 (uri_map at 2493,2501,2513) | ClientFileOps (pub `file_ops()`) looks up uri_map verbatim: alias spellings miss the open-doc entry — version_of/read_text fall through to disk and write_text's open-document guard is bypassed (writes disk behind the editor) | probe fileopsalias: open(space)=Ok canonical %20; version_of(canon)=Ok(Some(1)) vs version_of(space)=Ok(None); read_text(space)=Err(NotFound) via disk fallthrough; write_text(space)=Ok(()) and disk file created with alias content; write_text(canon)=Err(Permission) (fileopsalias.txt) | one canonical URI form at every client boundary (W36 claim); open docs never written via FileOps | canonical_or_verbatim_uri(uri) for the three uri_map lookups (same helper as DiagnosticsStore) |
| W39-02 | LOW | scode-lsp | server.rs:431 | DiagnosticsStore::generation(server_id, uri) is the one uri-keyed store entry W38 did not canonicalize: alias lookups return 0 while uri_generation(alias)=1 | probe diaggen: publish(canonical); generation(mock,canonical)=1 but generation(mock, space/FILE/dotdot/localhost alias)=0 for every alias while snapshot/has_entry/uri_generation all hit (diaggen.txt) | canonical diagnostics lookups at every store entry point (W38 claim) | canonical_or_verbatim_uri(uri) at generation(), like the other seven entries |
| W39-03 | MEDIUM | scode-lsp | tests/w30_regressions.rs:561 (o1), :1092 (w38_r1) | flaky o1: w38_r1_close_rename_watchdog_no_deadlock is the only heavy w30 test without serial() (mock_server_entry aside); its 8 hammer threads run parallel with o1 and inflate o1's per-process voluntary_switches past bound 20 under load | crate debug run1: o1 FAILED switches=21 (bound 20), w30 binary 28.57s at load ~9.9; isolated o1 x3 switches=1 pass; full rerun passes (guard-crate-debug.txt, guard-crate-debug2.txt) | regression suite must be deterministic-green post-fix (W33-03 class) | add serial() to w38_r1_close_rename_watchdog_no_deadlock (every other heavy w30 test takes it) |

## Closure of W37-01..05 and W35-01..04

- W37-01 VERIFIED: probe deadlock 41,256,297 ops/30s no stall (W37 stalled at 490 ops/5s); syncstress 8,746,387 ops/12s inverse_violations=0 reopen_fails=0. did_close now takes uri_index→docs (sync.rs:705-706), same order as did_open/validate_rename_uri/rename_uri.
- W37-02 VERIFIED: renamerace2 rerun edits=33,104 renames_ok=17,279 violations=0 rename_errs=0 (W37: 367 violations); clientstress (edit+rename+open/close+diagnostics/save threads, 12s) edits=15,359 renames=8,752 violations=0 rename_errs=0 opens=closes=19,487. flush_lock held across validate→notify→rename_uri (client.rs:2241).
- W37-03 VERIFIED: collision probe openB(%20)=Err(E_CONFLICT "already open as doc:9901"), survivor intact; duprace 200 barrier races exactly_one_ok=200 both_ok=0; sequential alias matrix conflicts for space/FILE/dotdot/localhost (%2e and %2f remain distinct canonical forms, consistent with sync on both sides).
- W37-04 VERIFIED by simulation: o7 paired median >=1.00 (tests/w30_regressions.rs:373) is green on 3884^1 by construction (W38 changed no transport code; HEAD-file-on-base median_paired=1.380) but discriminates a revert — probe o7sim median(checked1/fast)=1.211 vs median(checked2/checked1)=0.894 at n=1000, so a checked-as-fast path fails the bound decisively.
- W37-05 VERIFIED except W39-02: diaglookup snapshot(space)=1 snapshot(FILE)=1 uri_generation=1 has_entry=true; diaggen clear_uri(space) clears the canonical entry. Residual generation() is W39-02; FileOps (W39-01) sat outside W37-05's four wrappers.
- W35-01..03 re-verified: all 5 w36 tests red on c1f4b5d (rerun below) and green in HEAD suites; the W35-01 race residue is closed by W37-02 above. W35-04 = W37-04 above.

## Invariants attacked (probes under research/probes/w39-review-lsp/)

- Lock pairs audited exhaustively (every .lock() site in src): sync has one nested pair (uri_index→docs, identical order in did_open/validate_rename_uri/rename_uri/did_close); client flush_lock is outermost in open/change/flush/close/rename/on_ready/feature-send and every other client guard is a statement temporary; server status() inner→conn has no reverse (conn/child take() bodies touch only ServerConn atomics/queue); HookSlot clones under its lock then calls outside it; transport locks are temporaries. No remaining inversion found — syncstress/clientstress/deadlock are the empirical half. has_pending_open_ready holds open_wanted across sync/supervisor reads (client.rs:465): contention only, no cycle (no path takes docs/supervisors/inner then open_wanted).
- Notify/park audited (untouched by W38): watchdog enable→recheck→park with Failed signalled by notify_waiters only (manual start is a direct call), diagnostics change_waiter enable→snapshot→park, flush-timer seq recheck after store(false) — no lost wake-up found; watchdog/o11 tests green in suites. The o1 excursion in run1 is test interference (W39-03), not a product wake-up loss (isolated switches=1).
- Two-phase did_rename_files: post-notify rename_uri Err is unreachable through Client (every sync mutator takes flush_lock; rename_errs=0 in both races). Standalone DocumentSync users composing validate→notify→rename get no flush_lock — API caveat only, not filed (Client owns its sync Arc and exposes no accessor to it).
- Beyond-row changes in 3884a9d reviewed: diagnostics canonicalization also covers publish/clear_uri (probed benign); did_open now holds uri_index across the docs insert (atomic vs rename, intended); no Cargo or public-API changes (canonical_*/validate_rename_uri are pub(crate)); no removed checks beyond the o7 rewrite.

## Red-proof results (HEAD test file copied into scratch worktrees, --release, sources touched; worktrees removed)

- On 3884^1=0026fd4 (red-base-w38.txt): w38_r1 RED deadlock watchdog "completed 4/8, ops=18756"; w38_r2 RED violations=90 (edits=7023 renames=3624, first stale didChange line 83); w38_r3 RED "did_open accepted a second DocId for the same canonical uri"; w38_r5 RED snapshot(space) left=0 right=1. Filtered run: 0 passed / 4 failed.
- o7 on 0026fd4: ok, median_paired_ratio=1.380 median_fast=38.758µs (expected green — see W37-04 simulation; red-base-o7.txt).
- On 9c702de^1=c1f4b5d (red-base35-w36.txt): all 5 w36 tests RED (verbatim-uri open, rename-to-held reported true, invalid rename accepted true/()) — W35-01..03 discrimination intact.
- Shared-target caution repeated: the first HEAD release run reused the base-worktree binary via $HOME/cache/merge-target (all 4 w38 tests red with base assertions); touching HEAD lsp/doc/proto sources forced a rebuild, rerun green (guard-crate-release2.txt).

## Guards (HEAD 2de08c5; loads 3.7–10.7 across runs)

- Crate debug --all-targets: rerun 122 passed + 1 ignored exit 0 (first run o1 flake = W39-03). Release --all-targets: 122 passed + 1 ignored. Release --ignored: real rust-analyzer 1 passed (3.49s).
- Fuzz: c1_multi_edit_text_oracle PROPTEST_CASES=12000000 --release, 167.61s, 0 failures.
- Workspace debug --no-fail-fast: 752 passed / 1 failed / 6 ignored (152s). The one failure is scode-app w18_m2 (external rename at IndexReady; passes isolated x2 in ~0.9s — watcher timing under parallel workspace load), and totals include the W32 app merge under HEAD (6th ignored is w32_gaps' slot). Recorded for honesty; not an lsp-crate failure and outside this brief's crate scope.
- Clippy --workspace --all-targets -- -D warnings exit 0; fmt --check exit 0. TLC not run: grep finds 0 hits for canonical/flush_lock/uri_index/rename in specs/tla/LspSync.tla (same call as W33/W35/W37).

## Re-measured numbers (W29 probe rebuilt under research/probes/w39-review-lsp/w29probe/; load 4.51 at start)

- didchange_current_1mb p50 240.4µs / min 232.8µs (W36 note 238.9/230.2, W37 rerun 224.5/216.9) reproduces — no regression. idle_real_client 3 voluntary switches/10s exact (note 3/10s).

## For the owner

1. Fix W39-01 (canonical_or_verbatim_uri in ClientFileOps' three uri_map lookups) before FileOps takes alias input from any new caller: app traffic is canonical path_to_file_uri today so this is latent, but the write_text open-doc guard bypass should not ship as-is.
2. Fix W39-02 (one line in generation()) and add serial() to w38_r1 (W39-03) in the same small lsp patch.
3. docs/prd/060 §9: extend W38's canonical-diagnostics sentence to name generation() and the ClientFileOps lookups once fixed; W38's lock-order, flush_lock and duplicate-open sentences are accurate as shipped.
4. Scratch base worktrees ($HOME/cache/w39-w39-review-lsp-base and -base35) removed; sibling untracked files (w35-review-syntax note, w41-nsh probes) untouched.