# W35 — re-audit after the W34 fixes: scode-lsp (doc/proto guards only)

| | |
|---|---|
| Status | complete |
| Owner | w35-review-lsp-doc agent for orchestrator (t5g) |
| Last updated | 2026-12-15 |
| Depends on | research/notes/w33-review-lsp-doc.md, research/notes/w34-fix-lsp.md, research/notes/w30-fix-lsp.md, research/notes/w29-perf-lsp.md, ROOT-CORE-SUMMARY.md §12 |

**Verdict: CHANGES NEEDED** — 0 critical / 1 high / 3 medium / 0 low. W33-01..04 verified closed; new findings in the fixes' neighbourhood. Audited merge ccf72cb; scope crates at c90fa1e (= HEAD f836e4a, drift is docs/scode-app only, scope diff empty).

## Findings

| id | sev | crate | file:line | what | reproducer (observed) | invariant | proposed fix |
|---|---|---|---|---|---|---|---|
| W35-01 | HIGH | scode-lsp | client.rs:2256,2259 | did_rename_files ignores rename_uri Err (conflict) yet repoints uri_map: rename A->B's held URI returns Ok(true); sync keeps A's URI but uri_map[B]=A | probe renameconflict: control A flush Ok(1); conflict rename Ok(true); B edit flush Ok(1) but NO didChange for cb on wire (A's version gate skips, then commit); A edit2 flush Ok(0), no wire — both docs silently desync | mirror == server text; flush Ok must mean sent | update uri_map only on rename_uri Ok and propagate Err; validate locally before notifying servers |
| W35-02 | MEDIUM | scode-lsp | sync.rs:241,250; client.rs:595,317 | did_open validates Url::parse but stores and sends verbatim; typed didChange re-parses and serializes normalized — parseable non-canonical URIs mismatch didOpen vs didChange | probe canonical: didOpen `file:///my file.rs` vs didChange `file:///my%20file.rs`; `file:///a/../b.rs` vs `file:///b.rs`; `FILE://` vs `file://` (didClose verbatim) | W34 claim "didChange sends same URI string didOpen sent"; diagnostics/coords lookups are verbatim-string-keyed (uri_map, DiagnosticsStore) | store parsed.to_string() at did_open (return it in DidOpenOut) or reject when parsed != input with E_LSP |
| W35-03 | MEDIUM | scode-lsp | sync.rs:632; client.rs:2230 | rename path never validates: invalid URI accepted into DocState, notified via didRenameFiles, didChange sent verbatim via the W34 fallback and committed | probe rename-sync: rename=Ok uri_of=`not a uri`, flush_due pending uri=`not a uri`; renameclient: did_rename_files Ok(true), flush Ok(1)/Ok(0), wire didChange uri=`not a uri` | W34 R2 validated-at-open (rename_uri is a second URI-setting entry point); flush fallback masks the wedge by sending instead | validate (and normalize per W35-02) in rename_uri; did_rename_files returns Err before notifying on invalid |
| W35-04 | MEDIUM | scode-lsp | tests/w30_regressions.rs:456 | o7 ratio >=1.05 (release-only) flakes at HEAD: runs 1.10, 1.07, 0.99 FAILED, 1.08 at load 2-3.5; base red was 0.97 — post-fix and pre-fix distributions overlap | `O7 regression: fast/checked ratio 0.99 (fast 72.459us, checked 72.053us, bound >= 1.05)` on HEAD release | regression proof must stay green post-fix (W33-03 class); o6 ratio form is stable (1.76-1.97 x4) | widen rounds/median and lower bound to >=1.00, or isolated resize-vs-extend microbench (w29 probe: resize+copy 26.7us vs extend-copy 17.4us p50 discriminates); keep 250us ceiling |

## Closure of W33-01..04 (red-proof: HEAD test file on base worktrees, --release)

- W33-01 VERIFIED: probe watchdog Degraded(3)->(4)->Failed(5) at 400ms, manual restart re-arms to Failed(5); w34 test red on 280b119 (`never reached Failed ... Degraded failures: 0 after 10.007s`), green HEAD (Failed in 336ms).
- W33-02 VERIFIED on the did_open path: probe uri invalid at open=Err E_LSP `relative URL without a base`, untitled flush Ok(1)/Ok(0); both w34 URI tests red on 280b119 (`did_open accepted an invalid document uri`), green HEAD. Residual variants are W35-02/03 (no wedge: fallback sends).
- W33-03 VERIFIED (o6): red on d4cdccb ratio 1.01 (740/751ns); HEAD 1.77, 1.77, 1.97, 1.76 (x4, stable). The o7 companion assert is W35-04 (red on d4cdccb ratio 0.97, 79.441/77.328us).
- W33-04 VERIFIED: red on d4cdccb `o3 ... allocated 7086 times (bound 5000)`; HEAD 4085. The why-comment now states worker-thread exclusion by design. (d4cdccb base got HEAD test file + HEAD mock fixture only.)

## Invariants attacked (probes: research/probes/w35-review-lsp-doc/)

- Watchdog/shutdown: spawn-fail Degraded -> Failed(gave up) + manual re-arm (above). Supervisor binary-not-installed Failed parks (failures=0 stable 1.2s), manual start after install -> Ready (probe notinstalledsup): Failed notify_waiters-only is safe because manual start is a direct call. Direct `guard.state=Failed` at server.rs:1232 is benign: the inner loop rechecks failures>=5 before sleep/start and set_state(Failed) at loop top.
- Hooks order (fire_disconnect before Degraded, client.rs:297 on_disconnect ignores state; sole ServerHooks impl is ClientInner): no observable finding; ordering also prevents a forget-after-reopen race.
- positions 448 cases/0 mismatches, SWAR 26761/0, CR-CR 16/0, frame truncated=Err(EOF)/zero=Ok — identical to W33 (scode-doc unchanged since W33, diff empty).
- Behaviour changes beyond W34 rows, reviewed with no further findings: set_state releases lock before signalling (Degraded: pending+notify_one; Failed: notify_waiters); redundant init-fail/disconnect signals removed; flush fallback builds generic JSON (range to_value Null unreachable for lsp_types::Range; send Err retains pending as before); did_open validation precedes E_CONFLICT (invalid URI + live doc -> E_LSP); o7 rewritten fresh-clone -> reused stream (disclosed in W34 disagreements; see W35-04); merge touches no Cargo files and no public types.

## Guards (load 1.6-3.6 at crate suites; HEAD f836e4a, scope crates = c90fa1e)

- Debug --all-targets: scode-lsp 112 passed + 1 ignored (62+3+33+14), scode-doc 80, scode-proto 60. --ignored: lsp real rust-analyzer 1 passed (4.41s); doc/proto have no ignored tests.
- Fuzz --release, 0 failures: lsp c1_multi_edit_text_oracle PROPTEST_CASES=12000000, 150.84s; doc observe_props 1.6M 130.55s, delta_props 1.5M 127.49s, coord_roundtrip_props 1.2M 157.20s.
- Workspace debug --no-fail-fast: 724 passed / 0 failed / 5 ignored at f836e4a (brief: 713 at c90fa1e; +11 is the mid-audit W31 scode-app merge, scope diff verified empty). Clippy --workspace -D warnings exit 0 (only the known manifest unused-dep warning); fmt --check exit 0. TLC not run: grep shows LspSync.tla has no watchdog/Degraded/Failed/URI action (same call as W33).

## Re-measured numbers (W29 probes rebuilt; load 2.30 lsp / 1.57 doc at start)

- LSP: didchange_current_1mb p50 240.6us/min 220.1 (note 238.9/230.2, pre-fix 726us) reproduces; idle_real_client 3 switches/10s (note 3/10s) exact.
- Doc: observe_scattered_10mb 11,524 B/op exact, p50 3.10ms/min 2.66ms (note 11,524 B/op; 3.34/2.68ms at load 3.24); slice_byte_64k 64,064 B/op exact, p50 2.026us (note 2.02us); doc_text 10,485,792 B/op exact. All W29 CHECK lines 0 mismatches.

## For the owner

1. Fix W35-01 before relying on did_rename_files when the target URI is open elsewhere: both docs silently desync while flush reports Ok.
2. Decide the canonical URI form once (W35-02+03): normalize at did_open and rename_uri (store the parsed string) — fixes mismatch and rename bypass together; amend the W34 §9 owner text (the same-string claim is false for non-canonical parseable URIs; app traffic via path_to_file_uri is already canonical).
3. W35-04: recalibrate the o7 proof as proposed or accept a documented release-only flake; production framing shows no regression (58-73us avg vs 250us ceiling).
4. HEAD drift during audit: 8d8977f -> f836e4a (W31 app merge); scope crates byte-identical to c90fa1e. Scratch worktrees removed; sibling untracked files untouched.
