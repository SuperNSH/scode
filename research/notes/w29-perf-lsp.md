# W29 perf pass — scode-lsp

| | |
|---|---|
| Status | complete (probe-measured; crate read-only, no code changed) |
| Owner | w29-perf-lsp agent for orchestrator (t5g) |
| Last updated | 2026-12-15 |
| Depends on | W29-common, docs/prd/060-lsp.md, docs/adr/0004-lsp.md, specs/tla/LspSync.tla |

Method (verified): probe binaries in research/probes/w29-perf-lsp (release, CountingAllocator copied from crates/scode-bench/src/alloc_tracker.rs verbatim; oracle = in-process string/Vec clone). Three runs of the main probe, agreed within noise except where noted. Box state: 1-min load 3.8–13.1 across runs (sibling agents + orchestrator pre-warm cargo) → p95 untrusted throughout, p50/min + same-run ratios are the evidence. Techniques: rust-service-comms copy-ladder, rust-fast-path-equivalence (every shortcut below keeps the old route as oracle/assert), rust-string-perf / rust-ownership-reuse (Arc vs Box clone census), rust-fast-architecture (park-don't-poll).

## 1. Hot-path map (p50, probe r3; allocs/op from CountingAllocator)

| Path (file:line) | p50 | allocs | PRD 060 budget | Verdict |
|---|---|---|---|---|
| didChange 190k doc insert (sync.rs:292) | 133 µs | — | none stated (§5) | coords rebuild dominates |
| didChange 1MB lines insert@0 (sync.rs:292) | 726 µs (984/768/726) | — | none stated | FAIL vs any sane typing budget; see O2 |
| atoms: DocCoords::new 1MB lines (coords.rs:2155) | 1331 µs | 1103 / 1.26 MB | — | per keystroke |
| atoms: apply_edits insert@end 1MB (diff.rs:1844) | 1391 µs | 2 | — | linear utf16 scan (diff.rs:1860) |
| flush_due peek 100 docs×200 (sync.rs:438) | 688 µs | 20 201 / 828 KB | — | every timer attempt re-clones; O5 |
| diag 5k frame+parse+convert (transport.rs:198, features.rs:98,162) | 30 µs + 2.6 ms + 1.0 ms ≈ 3.6 ms | 10 004 + 10 001 | ≤20 ms (060:216) | PASS, 18% of budget at load ≥4 |
| diag Value route (pre-opt#1 replica) | 38.7 ms | 160 021 | ≤20 ms | already bypassed in prod; floor reference |
| completion 1000 items, prod route Value→from_value→convert (client.rs:1661) | 1.38 ms | 21 010 | overhead ≤5 ms (060:214) | PASS at worst-fixture size; O3 |
| completion convert only (features.rs:197) | 53 µs/1000 | 1001 | ≤5 ms | floor |
| didChange encode n=200 (client.rs:605, transport.rs:487) | 354 µs | 5217 / 1.11 MB | none stated | O4 |
| framing small frame (transport.rs:198) | 0.2 µs | ~0 (reused) | — | floor |
| position batch 5k (positions.rs:174) | 21 µs | 1 | — | floor |
| routing servers_for / next_id (router.rs:604,626) | 0.1 µs / ~0 µs | 3 / 0 | — | floor |
| Idle, 1 Ready mock server (server.rs:1084, client.rs:924) | 53.2 switches/s (532/10 s, all threads) | — | ≤1/s (brief target) | FAIL 50×; O1 |
| diagnostics_debounced poll (client.rs:1271) | 10 ms sleep loop while awaiting | — | 150 ms debounce (§6) | bounded-wait only; in O11 |

Unmeasured: client RSS vs ≤10 MB (060:217) — no probed number; server-time-dominated budgets (hover/definition/format) excluded by design.

## 2. Opportunities, ranked by measured gain

| ID | Change (file:line) | Measured before → after | Invariant + guard | Effort | Verdict |
|---|---|---|---|---|---|
| O1 | Watchdog: drop 25 ms timeout in wait_for_disconnect (server.rs:1102); enable() first, then re-check pending/Degraded (already re-checks at :1099) | idle 53.2/s real client, 55/s replica → 0 polls/2 s, 2 switches/2 s fixed replica | M4 lost-wakeup race; guard: server.rs watchdog tests + integration restart tests, notify-before-poll test | S | DO — only idle-budget violation; spawned per installed recipe at client.rs:924 even before lazy start |
| O2 | Rope mirror in DocumentSync::did_change (sync.rs:373-374): clone coords rope, ropey insert, DocCoords::from_rope; materialize String only on full-send flush | replica atoms 1MB lines: coords_new 1331 µs/1103 allocs → rope edit+from_rope 234 µs/6 allocs; 1-line 1082 → 55 µs; projected didChange 726 → ~240 µs (estimate from atoms, end-to-end unmeasured — crate read-only) | text invariant (mirror == server text); guard: sync text-oracle proptest + probe rope==String assert | M | DO — biggest typing-path win; also kills diff.rs:1860 linear utf16 scan |
| O3 | Typed response decode: ReqQueue carries bytes/RawValue, features from_slice typed envelope (transport.rs:401 parse_message clone, client.rs:1661/1726/1884/1984/2177 from_value) | completion 1000: 1382 µs/21 010 allocs → 581 µs/5003 (2.4×); diag already done (opt#1) | Apply guard + error mapping unchanged; guard: mock integration suite (completion/hover/rename/format), LspSync Apply | M–L | DO — same pattern on every feature reply |
| O4 | Typed didChange encode: Serialize DidChangeTextDocumentParams instead of json! per change + to_value(range) (client.rs:605) + json! wrap (transport.rs:487) | n=200: 354 µs/5217 allocs/1.11 MB → 36 µs/205/73 KB (10×); n=1: 2.2 µs/43 → 0.6 µs/6; probe asserts parsed-Value equality | wire equivalence (keyorder differs, JSON object unordered); guard: golden didChange traces in integration tests | S–M | DO |
| O5 | ContentChangeOut.text Box<str> → Arc<str> (sync.rs:115) so flush_due peek clones are refcounts | replica 200×4 KB: 27.2 → 1.1 µs (25×); flush fixture allocs 20 201 → ~200 by construction | peek/commit prefix semantics (F1) unchanged, texts immutable after queue; guard: sync flush/commit tests + W10 concurrent fuzz | S | DO |
| O6 | Conversion chain: drop redundant re-validation in line_col_to_lsp (positions.rs:58; sync.rs:359-368 calls utf16_to_line_col + line_col_to_lsp per endpoint) | unicode utf16 1.6→0.7 µs, utf8 1.3→0.3 µs per range; ascii ≤0.2 µs | M1 bounds-check (positions.rs:63) — utf16_to_line_col bound already proves it; guard: positions proptest roundtrips | S | DEFER — real but ≤1 µs/edit vs O2's ~500 µs; bundle with O2 |
| O7 | Framing body: fill_buf-chunk extend instead of resize(len,0) zeroing (transport.rs:322) | resize+copy 27.7 µs vs extend-copy 18.0 µs per 650 KB frame (zeroing = 6.4 µs, 21% of 29.9 µs frame read, 0.2% of diag parse) | exact frame bytes; guard: transport roundtrip tests | S | DEFER — safe (no set_len needed) but framing is 1.2% of diag path |
| O8 | read_line_bounded: memchr for newline (transport.rs:56) | 8 KB no-newline: 1.5 → 0.1 µs; typical 24 B header line: 0.0 → 0.0 µs | bounded-header semantics unchanged; guard: frame_caps tests | XS | DEFER — only pathological streams gain; adds memchr edge (already locked 2.8.4 via scode-doc) |
| O9 | Header parse borrowed &str, drop per-line to_string (transport.rs:228) | 1 alloc/24 B/line, 0.1 µs → 0 allocs | header parse equivalence; guard: transport tests | XS | DEFER — bundle with O8 framing touch |
| O10 | ReqQueue i64 map: FxHash instead of SipHash (transport.rs:513) | cycle512 insert+remove: std 32.5 µs → fx 7.9 µs (63→15 ns/op); BTreeMap 23.2 µs | keys are self-generated sequential ids, not wire-controlled; guard: req_queue tests | S | DEFER — ~0.1 µs/request vs 5 ms budget |
| O11 | DiagnosticsStore borrowed-key lookups (generation server.rs:396 builds 2 Box/call; snapshot scans all keys: 1.1 µs @501 entries) + Notify instead of 10 ms poll in diagnostics_debounced (client.rs:1271) | publish 0.3 µs, generation 0.1 µs/2 allocs, nested-map lookup 0.1 µs/0 allocs by construction | generation monotonicity (W14); guard: diagstore tests | S–M | DEFER — ≈1 µs/call; poll cost is wakeups only while a caller awaits (≤3 s bound) |
| O12 | Drop serde_json float_roundtrip (Cargo.toml:87) | floats 100k: 2.9 ms with vs 2.1–2.6 ms without (1.2–1.4×); ints ≈equal (1.26 vs 1.07–1.59 ms, noise); diag Value parse with-feature faster (10.4 vs 23–26 ms, mechanism assumed codegen — unverified) | BenchRecord 1-ULP roundtrip (Cargo.toml:85) breaks | S | NO — LSP hot payloads carry no floats; feature is workspace-wide |
| O13 | convert_completion kind via match chain vs to_value (features.rs:206) | 53.1 vs 51.6 µs/1000 items, allocs identical 1001 | kind mapping; guard: completion tests | XS | NO — measured no gain (to_value on enum is heap-free) |
| O14 | URI fast paths (features.rs:545 uri_to_path, :634 path_to_file_uri) | uri_to_path 0.3 µs/2 allocs → 0.1 µs/1 by memchr-'%' fast path; path_to_file_uri 0.2 µs/1 alloc | percent-decode correctness; guard: uri tests | XS | NO — sub-µs at every call site measured |

## 3. Floors reached

- Diagnostics 5k: 3.6 ms vs 20 ms budget at 1-min load 4–13 (≥5× margin); remaining cost is typed serde decode (~255 MB/s under load, 2 owned strings/diag by lsp-types design) — floor absent a borrowing decode (not proposed: lsp-types owns).
- Framing: 0.2 µs/small frame (buffers reused, transport.rs:148ff); 650 KB frame read 29.9 µs = 1.2% of its parse+convert — floor for this stack.
- Routing/positions: servers_for 0.1 µs, next_id ~0, batch positions 21 µs/5k — floors.
- Runtime shape matches PRD: caller-built 2-worker runtime (scode-app lib.rs:164-165), no thread_keepalive set → workers park (measured 5 switches/2 s taskless; the 53/s is solely the watchdog poll, replica-confirmed).

## 4. For the owner

1. Add to 060 §9: "Idle wake-ups ≤ 1/s per Ready server (voluntary+nonvoluntary ctxt switches summed over runtime threads, 10 s, mock Ready)" — decision: adopt O1 fix text (server.rs:1084-1102, timeout removed, enable-then-recheck).
2. Add to 060 §9: "didChange mirror update ≤ 250 µs p50 on 1 MB doc, single-char insert (probe method)" — decision: adopt as O2 acceptance gate (current 726 µs insert@0, worse at end).
3. ADR-0004 follow-up (internal, no text change needed): ReqQueue payload Value → bytes with typed feature decode (O3) and typed didChange encode (O4); wire JSON unchanged.
4. LspSync.tla text invariant (still open, ROOT-CORE-SUMMARY §7.6): gate O2 landing on the Rust text-oracle proptest covering the rope mirror — decision: extend sync proptest before/with O2, TLA text variable after.

## 5. Probes

research/probes/w29-perf-lsp/probe (main, doubles as mock child via SCODE_MOCK_LSP) + probe-nofloat (plain serde_json). README.md there has the one build+run command block; alloc_tracker.rs copied verbatim from crates/scode-bench/src/alloc_tracker.rs. Raw outputs retained in scratch $HOME/cache/w29-perf-lsp/{main-r3,float-r1,float-r2}.txt.
