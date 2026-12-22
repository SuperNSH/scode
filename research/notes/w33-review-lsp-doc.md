# W33 — independent audit of W30 perf changes: scode-lsp + allocator fix, scode-doc/proto

| | |
|---|---|
| Status | complete |
| Owner | w33-review-lsp-doc agent for orchestrator (t5g) |
| Last updated | 2026-12-15 |
| Depends on | research/notes/w30-fix-lsp.md, w29-perf-lsp.md, w30-fix-doc-proto.md, w29-perf-doc-proto.md, ROOT-CORE-SUMMARY.md §12 |

**Verdict: CHANGES NEEDED** — 0 critical / 1 high / 2 medium / 1 low. Audited merges 6e3c1bc (lsp), 90a24a0 (doc-proto), 207e885 (allocator) at HEAD 41fc800.

## Findings

| id | sev | crate | file:line | what | reproducer (observed) | invariant | proposed fix |
|---|---|---|---|---|---|---|---|
| W33-01 | HIGH | scode-lsp | server.rs:936,943,950,957; park :1173 | Watchdog parks forever after spawn/pipe-failure Degraded: those set_state(Degraded) have no signal_disconnect/notify (init-fail :1044, disconnect :1506 do); post-poll, a Degraded set after enable+recheck is never observed | probe watchdog: HEAD Degraded failures=0 at 3s and +2s after manual restart; base d4cdccb failures 2->4->Failed(5) in 400ms (results-head.txt vs results-base.txt) | M4: every Degraded episode reaches watchdog restart/backoff/give-up | signal_disconnect after each Degraded set in start(), or inside set_state on Degraded |
| W33-02 | MEDIUM | scode-lsp | client.rs:595 | didChange flush wedges forever on uri failing Url::parse: pending retained, Err every flush, while didOpen already sent verbatim | probe uri: HEAD flush1=flush2=Err("invalid document uri not a uri"), no didChange in record; base Ok(1)+didChange sent; untitled: control Ok both | flush liveness; didOpen/didChange uri consistency | validate uri at open (fail there) or send verbatim; never retain pending for permanently-invalid uri |
| W33-03 | MEDIUM | scode-lsp | tests/w30_regressions.rs:274,315 | o6 absolute 900ns bound passes pre-fix at low load (853ns measured on d4cdccb, load ~2-4); red only at load >=13 (fixer 901ns) | base run: o6 best=853ns bound=900ns ... ok | regression test must go red on pre-fix code | assert fast-vs-checked-chain ratio in-process (doc D-O3 form), not absolute ns |
| W33-04 | LOW | scode-lsp | tests/w30_regressions.rs:17 (207e885) | Thread-local allocator excludes worker-thread allocs: o3 pre-fix count 21,010 (global era) -> 7,086, margin over 6,000 bound 1.18x; comment claims all measured paths run on calling thread (reader/poll threads cross); 5-line comment block | base red run: o3 allocs=7086 (bound 6000) still red; HEAD o3=4085 | counting covers whole measured path, or bound justified per-thread | shared atomic counting while serial held (quiesce first) or re-derive bound; one-line accurate why: comment |

## Invariants attacked (probes, research/probes/w33-review-lsp-doc/probe/)

- positions fast vs checked chain: 448 cases, 0 mismatches (CRLF/CR-only/empty/unicode, both encodings, OOB incl. code+message).
- SWAR utf16_to_byte_in_str vs naive oracle incl. error code+message: 26,761 cases, 0 mismatches (32B straddles, surrogate splits, 1-4B chars).
- CR segmentation: 16 checks, 0 failures (tier-2 reconstruct <=256KiB, observe+line_starts to 400KB, 1020-4093 boundary sizes).
- frame: truncated body Err(Io "EOF inside frame body"), zero-length Ok; reader_loop Io->disconnect handling unchanged.
- rope mirror: DocCoords::new == from_rope (coords.rs:2182-2204); clone-then-apply leaves state intact on error; debounced enable-then-recheck sound by construction.

## Red-proof results (base first-parent + HEAD test file, --release)

LSP base d4cdccb (+HEAD mock fixture for big_completion): o1 red 105>20; o2 red 1109>20; o3 red 7086>6000; o4 red 8043>400; o5 red ptr-realloc assert; o7 red 26.55us>24us; o9 red 401>20; o11-gen red 2>0; o11-debounced red 191>60.
LSP o6 PASSED pre-fix (853ns<=900ns) -> W33-03. mock_server_entry: fixture entry, n/a.
LSP unit tests (positions equivalence, transport response_fast_shapes, typed_didchange_encode): new symbols absent pre-fix (grep 0 in base src) — compile-proof only, equivalence guards not red proofs.
Doc base a64629d (+HEAD test file): observe_scattered red 5,300,252B/5obs; text red 48,758,976B/3; slice_byte red 1,516,800B/20; utf16 timing red 206.6us vs naive 195.2us (>55% bound).
Doc differential + public CR test pass pre-fix by design (equivalence guards); diff.rs CR unit inserted into base diff.rs RED: fill_line_starts_bytes [0,3,5] vs coords [0,2,3,5] on "a\r\rb\r" — the actual CR proof.
207e885: flake-class fix, no deterministic red; HEAD test file used above.

## Guards re-run (this tree, load 6.8/4.1 at crate suites)

- Crate suites debug --all-targets: doc 80, proto 60, lsp 109 passed, 1 ignored; doc/proto --include-ignored identical pass; lsp --ignored release: real rust-analyzer 1 passed (4.92s).
- Fuzz LSP: c1_multi_edit_text_oracle PROPTEST_CASES=12000000 release — 148.84s, 0 failures.
- Fuzz doc: docsync_props observe/delta/coord_roundtrip PROPTEST_CASES=1000000 each release — 148.86s, 0 failures.
- Workspace debug: 701 passed / 0 failed / 5 ignored, exit 0 (brief expected 700 at 207e885; 41fc800 over it is docs-only — actual is 701).
- Clippy workspace --all-targets -D warnings: exit 0. Fmt --check: exit 0. TLC not run: brief conditional — LspSync/DocSync model no watchdog/restart/uri/tier action changed (grep).

## Re-measured headline numbers (W29 probes rebuilt in cache against this tree)

- LSP (load 10.00): didchange_current_1mb p50 232.4us/min 220.4 (note 238.9/230.2; pre-fix 726us) reproduces; idle_real_client 3 switches/10s (note 3/10s; pre 532/10s) reproduces.
- Doc (load 9.76): observe_scattered_10mb 11,524 B/op exact (note 11,524; pre 1,060,164), p50 6.52ms/min 3.73ms (note 3.34/2.68 at load 3.24); slice_byte_64k 64,064 B/op exact, p50 2.05us (note 64,064/2.02us); doc_text 10,485,792 B/op exact.

## Behaviour changes beyond report rows (reviewed, no further findings)

- LSP: ContentChangeOut.text Box->Arc (pub, noted); Pending Value->bytes internal; rename null-result Parse code same, message changed; InitEnvelope silent-Null unreachable via ReqQueue; encode_notification_typed empty-on-serialize-error unreachable for didChange params; frame EOF error text changed, Io handling same; clear_* notify wakes debounced to empty return; memchr dep (noted). parse_response_fast vs parse_message hunt (error null/{}/string/code-type, method:null, float id, duplicates): matches or falls back.
- Doc: CR-CR fix changes tier-2 edit selection on CR-only text (documented anomaly), reconstruction preserved via verify_whole; prescan-skip condition (either >cap) exactly equals tier-2 gate (both <=cap).
- 207e885: tree-sitter-highlight pin — grep: no crate references it; workspace builds/clippy pass without.

## For the owner

1. Land W33-01 fix before relying on auto-restart after spawn failures (exec-format, resolve-to-spawn race, pipe failure): currently wedged Degraded, manual restart does not re-arm.
2. W33-02: pick validation point (recommended fail at did_open/open_document); today a bad uri wedges flush permanently after didOpen was sent.
3. W33-03/W33-04: harden proofs (ratio assert; allocator accounting) — both are machine/load-sensitive as shipped.
4. Workspace count 701 vs brief's expected 700 — no action, recorded for the count's sake.
5. HEAD moved 41fc800->b100dc6 during audit (orchestrator docs/build commits; audited merges verified ancestors). Pre-existing deleted research/briefs/W30-fix-app.md untouched by this audit.
