# W29 — w29-perf-app: the per-keystroke pipeline and the event stream

| | |
|---|---|
| Status | complete (measured; p95 load-untrusted, see Method) |
| Owner | w29-perf-app |
| Last updated | 2026-12-15 |
| Depends on | research/briefs/W29-common.md; research/briefs/W29-perf-app.md; crates/scode-app/src/{project,features,poll,search,state,types,lib}.rs; docs/prd/030-architecture.md §§2,5; docs/prd/100-performance.md §2; ADR-0002 |

## Method (verified)
- Box: 6 vCPU EPYC; load (1-min) 19.5→5.9 across runs 1–2 and 9.9–12.0 / 3.5–12.9 in a confirmation run (sync3/mock2, resumed session), sibling cargo/rustc throughout → every p95 untrusted; verdicts use p50/min + in-process oracle ratios. Confirmation run reproduced allocs/bytes, O1 batch ratio (97.8→1.95 ms), drain (243 µs) and idle wakes (~317/s), while inflating CPU-bound p50s up to ~2× (quick-open 32 ms); table = runs 1–2. Release (thin LTO, codegen-units=1 per root Cargo.toml:98-101), ≥3 warmup + 30–50 iters, black_box, allocs via scode-bench CountingAllocator (verbatim copy in probe).
- LSP = mock server (scode-lsp mock-server, recipe exe = probe binary), not rust-analyzer. Fixtures (scratch): 10k-line Rust = 537,780 B, 1-char toggle at byte 267,820; 10 MB txt, 2,498 needle matches; 200-file search proj; quick-open reuses cache/w13-app-fixtures/bench-100k (100,001 files).
- Skills applied: rust-fast-architecture (single-writer AppState), rust-ownership-reuse (clone census), rust-shared-work (coalescing/queue bounds), rust-fast-path-equivalence (v4 kept beside v0 oracle, differential proof).

## 1. Hot-path map — per op p50/min in µs; allocs+bytes per op (CountingAllocator)
| Stage (file:line) | p50 | min | allocs | bytes | Budget (cite) | Verdict |
|---|---:|---:|---:|---:|---|---|
| `document_edited` 1-char/10k (project.rs:1304) | 1111 | 839 | 10 | 1.55 MB | sync ≤1 ms (030:66); onChange ≤2 ms @≤256 KB (030:163; fixture 538 KB) | OVER sync budget; input_edits = 812 µs of it (O1) |
| `apply_edits` 1-char/10k (project.rs:1338) | 1012 | 813 | 12 | 1.55 MB | same | same (O1) |
| edit+`highlight` viewport (features.rs:629) | 13639 | 9660 | 19 | 3.12 MB | slice ≤2 ms p95; incr-reparse 1k-line ≤8 ms p95 (100§2) | reparse-dominated, load-affected (O7) |
| `highlight` steady (features.rs:629) | 3.8 | 3.6 | 2 | 2.6 KB | ≤2 ms p95 | floor |
| edit+`folds` (features.rs:654) | 51305 | 43090 | 15 | 3.24 MB | — | reparse + full-doc folds scan (O7) |
| edit+`bracket_at` (features.rs:670) | 16488 | 13125 | 17 | 3.12 MB | — | reparse + bracket scan (O7) |
| `poll_events(ZERO)` (poll.rs:601) | 33 | 33 | 5 | 2225 B | ≤1 ms sync | ok per call; idle loop is O4 |
| `poll_events(500ms)` idle, 1 proj/1 doc | 155 vol-switches + 776 allocs per 500 ms (~310 wakes/s, ~1.6k allocs/s) | | | | zero polling (brief target) | FAIL: 3 ms sleep loop (poll.rs:882) (O4) |
| `poll_events(1000ms)` idle + mock LSP | 308 vol-switches, 3091 allocs, 792 KB alloc per s | | | | same | FAIL same (O4) |
| `poll_events` drain 1000 queued Completed | 503 µs/call (0.50 µs/event, 12 allocs total) | | | | — | floor |
| `document_edited` + mock LSP attached | 2576 | 1654 | 617* | 2.77 MB* | didChange enqueue ≤1 ms (030:164) | over under load; *allocs include tokio-thread bg work in window |
| `save_document` clean 538 KB (project.rs:185) | 4440 | 3809 | 193 | 4.26 MB | 1 MB save p50 5 ms/p95 20 ms (100§2) | heavy; wasted clean read (O3) |
| edit+`save_document` dirty | 8143 | 6883 | 244 | 5.82 MB | same | backup-after-first-write path ok |
| `find_in_document` literal 10 MB (search.rs:126) | 4687 | 4264 | 5069 | 17.2 MB | find-next 10 MB p50 10 ms (100§2) | within; coords+clone dominate (O2) |
| `find_in_document` regex 10 MB | 5456 | 4887 | 5430 | 16.9 MB | same | same (O2) |
| `find_in_document` absent literal | 2005 | 1716 | 63 | 16.3 MB | same | clone 367 µs oracle + scan |
| `replace_in_document` all 10 MB txt (search.rs:135) | 4834 | 4365 | 7573 | 17.0 MB | — | txt path; syntax doc adds O1 batch cost |
| `search_workspace` 200 files (search.rs:207) | 10484 | 6333 | 6974 | 16.1 MB | first-results budgets are 100k-file scale (100§2) | grep-scan-dominated |
| `quick_open` 100k-files warm (search.rs:317) | 16404 | 10335 | 7165 | 17.6 MB | p50 20 ms/p95 50 ms (100§2) | within p50 at runs 1–2 load (32 ms in load-10 confirmation run); allocs index-side (O10) |
| `undo_boundary` (project.rs:1479) / `document` info | 0.05 / 0.1 µs | — | 0 / 2 | 16 B / 74 B | ≤1 ms sync (030:66) | floor |
| `ShadowDoc` snapshot/clone, `DocSnapshot` clone (scode-doc shadow.rs:82) | <0.1 | — | 0 | 16 B | — | floor: ropey shared structure |

E2E keystroke (mock LSP, verified): 20 rapid `document_edited` → 20 `DocDelta`s (rev+1 each, no app-layer coalescing, 0 `AppEvent`s per keystroke) → exactly 1 `didChange` notification (`changes=20`, mock record); clean 5-edit burst → 1 notification + `DiagnosticsUpdated` at 229.9 ms (75 ms debounce floor, sync.rs:86, + load/poll granularity). Staleness: 1000 same-rev completions → 1000 `Completed`, 0 `StaleDropped` (poll.rs stale check vs `(DocHandle, Revision)`; hub-delivered count — wait-path Ok was 1/1000 under the 1000-deep issue burst, task cancellation, scode-lsp wave).

## 2. Opportunities, ranked by measured gain
| ID | Change (file:line) | Measured before → after | Invariant + guard | Effort | Verdict |
|---|---|---|---|---|---|
| O1 | `input_edits_for_delta` single-pass, no evolving-text clone/rescan (features.rs:35; callers project.rs:277,1311) | 1-edit: 812→~304 µs (v4 264 + text-clone 40, components measured); 99-edit batch: 164,859→~2,092 µs (79×). Differential v4≡v0: 300/300 random cases incl. unicode/newline edits | incremental≡fresh syntax tree; guard `w14_incremental_syntax_matches_fresh_open_200_sequences` (app tests:1276) + port probe differential as fuzz | M | DO — biggest keystroke win; v0 cost is O(offset)-per-edit scans + 2 whole-text clones (1.55 MB/op) |
| O2 | `find_locked` incremental line/UTF-16 coords, one ascending pass (search.rs:126) | coords-only loop 2477→1197 µs (replica, verified == app output on 2,498 matches); predicted find_regex 5456→~4180 µs (−23%, component arithmetic, labeled estimate) | ranges identical per match; guard: existing find tests + add multiline/unicode-match cases (fixture matches single-line) | S | DO |
| O3 | `save_locked`: read original lazily only when dirty (project.rs:201) | clean save allocs 4.26 MB→~3.73 MB/op (−538 KB = doc size, measured bytes_op); time saving est. ~0.1–0.2 ms of 4.44 ms p50 (labeled estimate) | backup-before-first-dirty-write unchanged; guards `backup_before_first_write_keeps_original_snapshot` (backup.rs:329), `faulty_save_preserves_original_and_takes_backup` (app tests:632) | XS | DO — removes a whole-file read+clone on every clean save |
| O4 | `poll_events`: replace 3 ms sleep loop with notify/condvar wait (poll.rs:601,882) | before measured: ~310 wakes/s idle, 1.6–3.1k allocs/s idle, poll_zero 33 µs; after UNMEASURED (design only) | timeout/batch semantics; guards poll tests in poll.rs w26 module + app poll tests | M | DEFER — measured problem, unmeasured fix; implement with in-probe A/B before DO |
| O5 | Derive `InputEdit`s from mirror coords (`ShadowDoc::utf16_to_byte`/`byte_to_line_col_byte`), no text materialization (features.rs:35) | components measured: coords 0.3 µs/edit-set vs v4-on-&str 264 µs; full variant UNMEASURED | same as O1; evolving-coord shift logic must be re-proven (differential) | M | DEFER — land O1 first, then prototype |
| O6 | Batch/debounce session persist per open (lib.rs:288; project.rs:157,177) | measured cold-storage (fresh `fixsess/`; warm re-run hits already-restored docs at ~20 µs/10 allocs): 2.6 ms/open flat @120 tabs (avg0-10 2601 µs, avg110-120 2865 µs), 336 allocs/open, session JSON 29,415 B rewritten per open; per-save persist = 0 B (code-verified: save_locked never persists) | session restore fidelity; guard `session_restore_after_new_app_and_corrupt_recovery` (app tests:969) | S | DEFER — cost split unmeasured (open vs persist), growth negligible at 120 tabs |
| O7 | edit+highlight/folds/bracket reparse cost (features.rs:80 `ensure_syntax`) | edit+highlight min 9660 µs, steady highlight 3.8 µs (floor) | eager-vs-lazy: app already reparses lazily once (W14); guard incremental≡fresh test above | L (syntax crate) | DEFER to scode-syntax wave — app-side is already lazy; 1k-line budget fixture not comparable under this load |
| O8 | FxHash for `docs`/`projects` maps (state.rs AppState HashMap) | get: SipHash 22.8 ns vs FxHash 2.6 ns (10k-entry map, 200k lookups) — but ~2–4 lookups/keystroke ≈ 0.008% of 1111 µs | hasher change is behavior-neutral for u64 handles | S | NO — below noise vs pipeline |
| O9 | `search_workspace` dirty-filter via HashSet (search.rs:240) | replica @50k matches×2 dirty is clone-dominated (50k `PathBuf` clones/op in both variants): run2 `contains` 5840 µs vs HashSet 7859 µs, confirmation run flipped (14222 vs 9926 µs) — indistinguishable | result set must stay identical | XS | NO — no measurable gain; replica floor is the clone, dirty count = open dirty docs |
| O10 | `quick_open` app-side (search.rs:317) | 16404 µs p50 within 20 ms budget; 7165 allocs/op originate in index `search_paths`, app adds lock+Arc+relock only | none app-side | — | NO — floor is scode-index (its wave) |
| O11 | Chunked rope scan for find (avoid `shadow.text()` clone, search.rs find_locked) | clone oracle 367 µs of 5456 µs (6.7%); chunk-boundary match logic UNMEASURED | matches spanning chunks must match whole-text semantics | M | NO for now — small share, correctness risk; O2 first |

## 3. Floors reached (measurement that proves it)
- Steady highlight 3.8 µs vs 2 ms budget (500× under); `undo_boundary`/`document` ≤0.1 µs; snapshot/clone <0.1 µs, 0 allocs (ropey share, shadow.rs:82).
- Event drain: 1000 queued → 503 µs total, 12 allocs (0.50 µs/event incl. hub forget + rev lookups). Coalescing: 20 edits → 1 didChange (`changes=20` ≤ 200 cap, sync.rs) — at floor.
- `shadow.text()` 45 µs vs memcpy-clone oracle 12 µs @538 KB: ropey chunk-flatten is the doc-crate floor (3.7×); app cannot beat it without a chunk API. HashMap get floor: SipHash 22.8 ns vs Fx 2.6 ns — irrelevant at keystroke scale (O8).
- LSP-enqueue delta (untrusted min 839 µs → mock-attached min 1654 µs) is dominated by input_edits (O1) + scode-lsp sync lock/merge (lsp wave); app-side forwarding (`live_client` trust check state.rs:220, lib.rs:323) is µs-scale by inspection — isolated app-only share UNMEASURED.

## 4. For the owner (exact proposed text, one line each)
- `docs/prd/100-performance.md` §2 Editing add row: `| Idle poll waiting (app, 1 project/1 doc, no events) | 0 wakes/s | ≤1 wake per event batch | merge |` (currently ~310 wakes/s measured — contradicts Idle CPU 0.0% p50 budget).
- `docs/prd/030-architecture.md` §5 line 163 amend: append `input-edit conversion ≤100 µs at 512 KB (single-pass; no whole-text clone or from-zero rescans).`
- `docs/prd/100-performance.md` §2 Intelligence: no change (highlight/reparse budgets already ≤ measured steady-state; reparse-at-10k-lines needs a quiet-box run before any new line).

## 5. Probes
- `research/probes/w29-perf-app/src/main.rs` (sync stages, v0/v1/v3/v4 + differential, find replica, hash, save/session/search/quick) + `src/alloc_tracker.rs` (verbatim from crates/scode-bench/src/alloc_tracker.rs); `mock` mode = mock-LSP pipeline (coalescing, idle poll, drain-1000). Scratch fixtures/logs under `$HOME/cache/w29-perf-app/` (not committed).
- Re-run: `cargo build --release --offline --manifest-path research/probes/w29-perf-app/Cargo.toml` then `$CARGO_TARGET_DIR/release/w29-perf-app-probe sync` (and `... mock`) with the W29-common env exports; requires the w13 100k fixture for the quick-open row.

hc send t5g 'w29-perf-app: DONE 3/4/4 input_edits single-pass cuts 99-edit batch 165ms→2.1ms (79x) and 1-char keystroke conversion 812→304µs'