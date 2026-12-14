# W8-fix-lsp — close W7 review findings for `scode-lsp`

| | |
|---|---|
| Status | **DONE** — 20/20 findings CLOSED (1 CRIT, 4 HIGH, 7 MED, 8 LOW); opt #3 DEFERRED (below) |
| Owner | W8-fix-lsp agent |
| Last updated | 2026-12-14 |
| Depends on | `research/notes/W7-review-lsp.md`, `research/briefs/W8-fix-lsp.md` |
| Method | Regression tests written first and run on pre-fix code (failing assertions quoted), then fixes; Divan before/after on this box; scratch fuzz crate `$HOME/cache/w8-lsp/fuzz` (deleted after) 185 s/phase × 3 phases in parallel, release. Every shell: `TMPDIR=$HOME/cache/tmp`, `CARGO_TARGET_DIR=$HOME/cache/w8-lsp-target`. Scope honored: only `crates/scode-lsp/**` + this report edited. |

## Findings

| # | Sev | Verdict | Fix (file:line) | Regression test + pre-fix failure |
|---|---|---|---|---|
| C1 | CRIT | CLOSED | Queue each delta's edits descending: `sync.rs:312` (`.iter().rev()`), deltas keep order | `c1_minimal_multi_edit_matches_sequential_server` + `c1_multi_edit_text_oracle` (proptest): `left: "aXXYbcd" right: "aXXbcYd"` |
| H1 | HIGH | CLOSED | Peek/commit split: `flush_due` no longer mutates (`sync.rs:368`), `commit_flush` (`sync.rs:429`); client commits only enqueued (`client.rs:301`) | `h1_flush_due_is_peek_until_commit`: `left: 0 right: 1` (pending discarded) |
| H2 | HIGH | CLOSED | Two-phase execute: re-validate versions, precompute results, snapshot+rollback (`features.rs:830,964`) | `h2_execute_plan_revalidates_version_and_is_atomic`: `stale plan must be rejected at execute, got Ok(()) text="HELLOed entirely"` |
| H3 | HIGH | CLOSED | `Pending` Drop + finish cleanups run once, cancel on drop, clear cancel hook (`router.rs:419,543`); client removes live/doc handles via Weak cleanup (`client.rs:878`) | `h3_pending_drop_runs_cleanup`: `left: 0 right: 1` (drop ran no cleanup); `leak_10k…`: `queue never drained after dropping pendings: 512` |
| H4 | HIGH | CLOSED | Bounded `read_line_bounded` for headers+stderr (`transport.rs:43`), preamble cap 32 lines/8 KiB (`transport.rs:32`), non-UTF-8→Malformed | `h4_preamble_junk_is_bounded`: `got Ok(Some(()))`; `h4_non_utf8…`: `got Err(Io("invalid utf-8…"))`; `huge_header_line…` (frame_caps): `allocated 8388608 bytes single (cap is 8192)` |
| M1 | MED | CLOSED | Utf16 bounds-checked vs coords (`positions.rs:68`); mirrored-doc conversion failures drop (diag/hover/format/location), diag drop counted (`server.rs:1270`, `DiagnosticsStore::dropped_range_count`) | `out_of_bounds_is_error_not_panic`: `lsp_to_line_col(u32::MAX,u32::MAX,Utf16).is_err()` assertion failed (was Ok); `m1_convert_diagnostics_…`: debug panic `LineColRange::new_unchecked_ordered requires start <= end` (proto position.rs:388) |
| M2 | MED | CLOSED | Capability routing in `issue` + per-feature enc pick (`client.rs:878`); bool-or-object parse, `false`=absent, top-level providers (`server.rs:1373`) | `m2_parse_capabilities_false_means_absent`: `save:false must not register didSave`; `m2_capability_routing_…`: `capable server must receive completion` (empty record B) |
| M3 | MED | CLOSED | `on_ready` only touches docs whose primary == ready server (`client.rs:207`) | `m3_on_ready_only_touches_primary_docs`: `left: Some(Incremental) right: Some(Full)` |
| M4 | MED | CLOSED | State-check watchdog wait + flag signal (`server.rs:1013,1023`); failures reset on Ready only after Failed (see Disagreements) | `m4_watchdog_wakes_even_if_signal_precedes_polling`: `watchdog lost wakeup: … failures: 0`; `m4_manual_restart_after_give_up_resets_failures`: `left: 5 right: 0` |
| M5 | MED | CLOSED | `start(&Arc<Self>)` passes Arc clones to connection/stderr tasks; `attach_self` now legacy no-op (`server.rs:1098`+) | `m5_supervisor_start_without_attach_self_reaches_ready`: `Err(LspTimeout "initialize timed out after 3s")` |
| M6 | MED | CLOSED | Lazy spawn on first open/feature per language (`client.rs:156`); `Client::start` spawns nothing | `m6_servers_spawn_lazily_on_first_open`: `left: Ready right: Stopped` |
| M7 | MED | CLOSED | `Drop for Client` → `begin_shutdown` spawns supervisor shutdowns (catch_unwind-guarded), clears hook cycle (`client.rs:272,406`) | `m7_dropping_client_shuts_down_servers`: `dropping Client must shut servers down` (no shutdown frame in 5 s) |
| L1 | LOW | CLOSED | Release only if `ReqQueue::cancel` removed entry (`server.rs:653`) | `l1_cancel_wire_releases_exactly_once`: `left: 0 right: 1` (second cancel freed id2's slot) |
| L2 | LOW | CLOSED | Max-seen preserved across None + sync-version floor via version hook (`server.rs:257,1270`) | `l2_unversioned_publish_does_not_reset_version_filter`: `v3 after v5+unversioned must be dropped as stale` |
| L3 | LOW | CLOSED | `ApplyPlan.ops` private + `validated()` (`features.rs:669`); checked execute re-checks policy (`features.rs:972`); ClientFileOps canonical-checks every FS op (`client.rs:1740`+) | `l3_client_fileops_rejects_outside_root`: `must be E_PERMISSION: Ok(()) created=true` |
| L4 | LOW | CLOSED | Checked id/generation increments + honest unreachable-exhaustion comments (`router.rs:618`, `server.rs:861`) | No feasible runtime test (u64 exhaustion unreachable); verified by clippy/doc + code inspection |
| L5 | LOW | CLOSED | Gated branch validates `full_len_utf16` before committing text/coords/rev (`sync.rs` did_change gated path) | `l5_gated_branch_validates_full_len_utf16`: `must validate full_len_utf16: Ok(())` |
| L6 | LOW | CLOSED | `ServerEvent` removed; `next_frame_with_body` implemented+used (`transport.rs:184`); lib.rs ADR pointer fixed; env doc = exact names + RUSTUP_HOME/CARGO_HOME/SSL_CERT_FILE (`server.rs:460`+) | `l6_filtered_env_includes_toolchain_vars`: `keys: ["PATH"]` (RUSTUP_HOME missing) |
| L7 | LOW | CLOSED | Tautology `is_ok()\|\|true` replaced with hard asserts; utf8 test now byte-exact (`position=0:7` from mock record); leak test asserts queue drains; text-oracle proptest added | Byte-exact utf8 assertion passes pre- and post-fix (wire was already correct; the gap was assertion absence). Others above |
| L8 | LOW | CLOSED | Debounce from last edit (`sync.rs` pending_since=now per change) + client flush timer, no external poll needed (`client.rs` schedule_flush_timer) | `l8_debounce_counts_from_last_edit`: batch flushed 90 ms after first edit; `l8_debounce_timer_…`: `debounced didChange never flushed without manual poll` |

## Optimizations (Divan, this box, median)

| # | Opt | Before → After |
|---|---|---|
| 1 | Typed direct diagnostics decode (one envelope parse, zero-copy frame buffer) | Value route (simulated pre-fix dispatch) **32.39 ms** → typed route **3.08 ms** (5k diag, ~10×); `diagnostics_batch_5k` 3.87 → 2.94 ms |
| 2 | Bounded header reads (H4) | 4 MiB header line: max single alloc **8,388,608 B** → **< 1 MiB asserted** (actual ≤ BufReader cap + 8 KiB line cap) |
| 3 | Avoid full DocCoords rebuild / don't hold lock across it | **DEFERRED**: needs lock-free compute/commit redesign in `did_change` + concurrency tests; reviewer's gain was an estimate (~0.65 ms @210 KB), not in brief's explicit lsp list |
| 4 | DiagnosticsStore Arc storage + `snapshot_shared` | deep-clone snapshot **215.6 µs** → shared **68.6 ns** (5k store) |
| 5 | Debounce timer (L8) | pull-only (unbounded without poll; probe 81.0 ms) → internal timer flushes ≤ ~window+poll after last edit with zero polling (`l8_debounce_timer_…` integration test) |

Other benches: `client_overhead_encode_decode_mock_reply` 856 → 882 ns (noise, ≤5 ms budget), `position_batch_5k` 29.8 → 19.9 µs (≤1 ms). Fixture note: `diagnostics_batch_5k` lines are 1-byte (`"x\n"`, char-4 ranges now dropped per M1 — parse still dominates); new route benches use 4-byte lines.

## Re-fuzz (scratch crate, release, 185 s/phase × 3 parallel)

- didChange differential (oracle = sequential server apply): **14,187,230 episodes, 0 divergences, 0 range-fails, 0 sync errors** (review phase C: 787,216 divergences + 2,999,939 range-fails / 5,406,821 episodes).
- Reader (mutations, header floods, preamble floods, Content-Length lies incl. u64max/-3, split buffers 1/3/7 B): **423,083 cases, 0 panics** (159,159 ok / 715,008 malformed / 30,354 oversized / 98,689 io frame outcomes incl. drain loops).
- Ranges/JSON (random + mutated publishDiagnostics, u32::MAX/999999/inverted ranges): **74,054,492 cases, 683,746 kept / 123,495,884 dropped, 0 OOB conversions** (review phase B: 44/46 converted ranges OOB).

## Verify

- `cargo fmt -p scode-lsp -- --check` OK; `cargo clippy -p scode-lsp --all-targets -- -D warnings` OK; `RUSTDOCFLAGS="-D warnings" cargo doc -p scode-lsp --no-deps` OK.
- `cargo test -p scode-lsp`: **43 lib + 3 frame_caps + 25 integration pass**; `--ignored` real rust-analyzer: first diagnostics **0.81 s** (≤3 s), completion Ok.
- `cargo test --workspace --no-fail-fast`: **all pass except 2 `scode-bench` scenario tests** (`w6_scenarios_tiny_shapes`, `tiny_scale_runs_every_scenario`), both `lsp_diagnostics_5k: converted 0 diagnostics, expected 24` — see Owner #7 (fixture outside W8 scope).
- Dependency direction: `cargo tree -p scode-lsp -e normal` contains no nsh/tree-sitter/hyper/reqwest (direct: tokio/serde/serde_json/lsp-types/parking_lot/tracing/scode-{doc,proto}). `#![forbid(unsafe_code)]` + `#![deny(missing_docs)]` kept; no new panics in production code.

## For the owner (proposed amendments — docs/specs untouched per brief)

1. **ADR-0004**: insert: "async-lsp 0.2.4 was evaluated against gates G1–G4 and rejected (uncapped Content-Length allocation, unbounded internal channel, first malformed frame exits the loop, no outgoing $/cancelRequest). The in-house MainLoop+ReqQueue in `transport.rs`/`server.rs` is load-bearing; the async-lsp dependency was removed." (lib.rs now points here.)
2. **060 §5**: replace debounce wording with implemented semantics: "75 ms debounce counts from the last edit; the client flushes via an internal timer (no external poll tick required). Full sync ≥150 ms apart; >200 changes collapse to full text."
3. **060 §4/§8**: note implemented as written — spawn after language detection (lazy), first Ready server *with the method's capability* wins (§8 now enforced in `issue`).
4. **060 §3**: amend "blocking reads on dedicated threads" → "stdio reads on async tasks (measured mock roundtrip 56–75 µs ≪ 5 ms overhead budget; moving fds needs unsafe, unjustified)".
5. **060 §10**: amend env wording from "minus secrets" to "exact-name allowlist (PATH/HOME/RUSTUP_HOME/CARGO_HOME/SSL_CERT_FILE/TMPDIR/…) minus secret keys; recipe env added explicitly" (safer than minus-secrets).
6. **LspSync.tla**: add a text/content variable with sequential-apply semantics for contentChanges (version-only model structurally missed C1); the Rust `c1_multi_edit_text_oracle` proptest covers it until then.
7. **scode-bench fixture (outside W8 scope, blocks workspace-green)**: one-line fix in `crates/scode-bench/src/scenarios.rs` (`lsp_diagnostics_record`): `let diag_text = "x\n".repeat(...)` → `"xxxx\n".repeat(...)` (char-4 ranges on 1-byte lines are now correctly dropped per M1). Until landed, the 2 scenario tests above fail.

## Disagreements / deviations from review sketches

- **M4 reset semantics**: unconditional `failures=0` on Ready (sketch) breaks crash-loop give-up for crash-on-didOpen servers (each restart briefly reaches Ready, counter never accumulates; `five_crashes_gave_up` hung Degraded/failures=1). Implemented: reset on Ready only after Failed (manual restart), plus existing stable-run reset at disconnect. Both tests pass.
- **M1 vs LSP clamp**: LSP defaults past-EOL columns to line length; followed the reviewer's explicit drop-with-count instead (stricter, avoids fabricated ranges). Consequence is Owner #7.
- **M2 provider location**: real rust-analyzer advertises providers at capabilities top level, not under `textDocument` (pre-existing parser bug the review didn't list; found via real-server completion=Unsupported). Parser now checks both shapes; mock restored to real shape.
- **L3 legacy `execute_plan`**: kept the 2-arg signature (version re-validation + atomicity) and added `execute_plan_with_policy` (path re-check) as the checked variant used by `Client::execute_plan`; the unchecked variant is documented as such. `ApplyPlan` construction is sealed outside the crate regardless.
