# W14-fix-lsp — close W13 review findings for scode-lsp

| | |
|---|---|
| Status | **2 CLOSED / 0 PARTIAL / 0 DEFERRED** numbered findings (0 critical / 0 high / 1 medium / 1 low in W13 review) + 1 uncounted doc note closed |
| Owner | W14-fix-lsp agent |
| Last updated | 2026-12-15 |
| Depends on | `research/notes/W13-review-lsp.md`, `research/notes/W12-fix-lsp.md`, `docs/prd/060-lsp.md`, `docs/adr/0004-lsp.md`, `specs/tla/LspSync.tla` |
| Method | W13 review read in full first; sync+features regression tests added and run on pre-fix code (failing assertions below), client helper tests proven against pre-fix timer semantics (stub body = old 1 ms floor / any_pending re-arm, failed, then fixed); Divan before/after ×2 after (load ~13–14); scratch fuzz in release under `$HOME/cache/w14-lsp` (deleted after; also run 15 s pre-fix to prove discrimination); every shell exported `TMPDIR=$HOME/cache/tmp` |

## Findings

| # | Severity | Verdict | Fix (file:line) | Regression test + pre-fix failing assertion |
|---|---|---|---|---|
| M1 | MEDIUM | CLOSED | `sync.rs:567` `next_flush_delay`: overdue pending reports debounce, never 0 (positive not-yet-due stays exact); `client.rs:698` `flush_timer_sleep` floors overdue at debounce then backs off debounce·2^n capped 16× (≥250 ms, ≤5 s); `client.rs:1092` timer tracks progress (`total_pending` `:454` + sent) and `did_change_seq` (`:125`, bumped in `did_change`); `client.rs:728` deadline re-arm requires progress or new work (incl. due-within-window safeguard), not `any_pending` alone; `client.rs:235` `on_ready` kicks locked flush + re-arms timer | `w14_m1_overdue_pending_reports_debounce_not_zero` (sync.rs:1312) — pre-fix FAIL: `left: Some(0ns) right: Some(30ms)` 'overdue pending must report the debounce floor, not zero'; `w14_m1_flush_timer_sleep_floors_overdue_and_backs_off` (client.rs:2518) — pre-fix-semantics FAIL: `left: 1ms right: 75ms` 'overdue pending must sleep a full debounce, not 1 ms'; `w14_m1_flush_timer_rearm_requires_progress_or_new_work` (client.rs:2557) — pre-fix-semantics FAIL: 'unflushable pending with no progress and no new work must not re-arm' |
| L1 | LOW | CLOSED | `features.rs:714` `claim_plan_path` claims canonical `PathBuf` in a `HashSet`; `features.rs:732` `plan_workspace_edit` canonicalizes via `policy.canonical_inside_uri` before claiming (rename claims both canonical sides, self-rename by variant spelling collides); execution already canonicalized identically | `w14_l1_variant_uri_spellings_rejected_at_plan_time` (features.rs:1554): percent-`%61`, `./`, `localhost`, double-slash × [Rename a→b, Edit variant(a)] + [Delete a, Edit variant(a)] + variant self-rename, all E_CONFLICT — pre-fix FAIL: 'variant uri (percent-%61: file:///.../w14-l1-%61.rs) after rename must be rejected at plan time: Ok(ApplyPlan { ops: [Rename ... Edit ...] })' |
| (doc) | — | CLOSED | `sync.rs:438` `flush_due` doc states the peek+send+commit serialization contract (W13 owner note a; uncounted, no severity) | doc-only, no test (contract already honoured by client `flush_lock`) |

## Optimizations (Divan median before → after run2; load ~13–14 both sessions)

| Bench | Before | After | Δ median (fastest before→after) |
|---|---|---|---|
| client_overhead_encode_decode_mock_reply | 971.2 ns | 850.7 ns | −12% (820.7→800.7 ns) |
| diagnostics_batch_5k | 2.882 ms | 3.084 ms | +7% (2.742→2.806 ms) |
| diagnostics_snapshot_deep_clone_5k | 209.1 µs | 217.2 µs | +4% (201.2→209.1 µs) |
| diagnostics_snapshot_shared_5k | 73.25 ns | 73.56 ns | +0% (71.69→71.68 ns) |
| diagnostics_typed_route_5k | 3.054 ms | 6.67 ms | +118% flagged (2.929→3.059 ms, +4%) |
| diagnostics_value_route_5k | 34.3 ms | 76.47 ms | +123% flagged (24.23→19.92 ms run1; slowest 234 ms run2) |
| did_change_1mb_insert | 546.2 µs | 516.5 µs | −5% (457.6→454.8 µs) |
| flush_peek_clone_100docs_x200 | 571.7 µs | 599.5 µs | +5% (522.7→559.2 µs) |
| position_batch_5k | 32.38 µs | 21.11 µs | −35% (20.27→21.01 µs) |

- Flagged medians are load-spike noise on untouched paths (typed/value routes; run1 after-medians 7.399/42.3 ms swing the other way; fastest samples comparable). Touched paths are perf-neutral as designed: `flush_due` executable code unchanged (doc only), the bench calls sync directly (client timer/seq not exercised), and L1 reuses the per-op `canonical_inside_uri` result that planning already computed (claim Vec→HashSet removes the O(n²) rescan on large plans). Substantive optimization is M1 itself: unflushable pending goes 932 ctxt switches/2 s (W13 probe) → ≤13 wakeups/s at the debounce floor, decaying to ~1/1.2 s at the backoff cap, then timer stops (re-arm via `did_change`/`on_ready`).

## Fuzz re-run (scratch release crate; categories that failed in W13: variant execute_plan, timer spin)

| Phase | Result |
|---|---|
| execute_plan variant differential, real FS (180 s, seed 0xC0FFEE1234567, 1–4 ops over 4 files × 5 URI spellings, plan+execute vs sequential single-op) | 235,191 trials: ok_both=34,513 plan_err_seq_ok=9,188 plan_err_seq_err=124,405 exec_err=67,085 **silent=0 atomic_breaks=0** (pre-fix 15 s discrimination run: **silent=188**, atomic=0) |
| Sequential didChange oracle + anti-spin invariant (180 s, same seed, ASCII multi-line, both encodings, Incremental+Full, flush every 1/2/3/5) | 581,719 episodes / 63,732,810 deltas: mirror **0 failures**; `next_flush_delay` pending⇒Some(nonzero) **0 violations / 127,465,620 checks** (pre-fix 15 s: zero_delays=3,639,857, mirror failures=0) |

## Verify

- `cargo fmt -p scode-lsp` + `--check` clean; `cargo test -p scode-lsp`: **57 unit + 3 frame_caps + 33 integration pass, 1 ignored**; `--ignored` real rust-analyzer pass (2.18 s to first diagnostics; one earlier run 3.19 s exceeded the 3 s budget under load~14, rerun passed); `cargo clippy -p scode-lsp --all-targets -- -D warnings` clean (pre-existing workspace-manifest `scode-app` warning only); `RUSTDOCFLAGS="-D warnings" cargo doc -p scode-lsp --no-deps` clean; `cargo bench -p scode-lsp` table above; `cargo test --workspace --no-fail-fast`: **559 passed / 0 failed / 4 ignored** (555 at HEAD + 4 new).
- Dependency direction unchanged, no Cargo.toml change: `cargo tree -p scode-lsp --edges normal | grep scode-` gives `scode-lsp -> scode-doc -> scode-proto` and `scode-proto (*)` only; `#![forbid(unsafe_code)]` + `#![deny(missing_docs)]` untouched. Public API: no signature change; `next_flush_delay` overdue semantics changed 0→debounce (documented at sync.rs:558; sole caller is the client timer). `claim_plan_path`/timer helpers/`did_change_seq` are private.

## For the owner

1. W12 amendment items 1–7 (ADR-0004 async-lsp rejection, 060 §5 debounce/flush atomicity, §4/§8 per-server didOpen, §3 async stdio, §10 env allowlist, `LspSync.tla` `serverText=mirrorTextAt(serverVersion)`, §6/§7 encoding+plan claims) — exact texts in `research/notes/W12-fix-lsp.md` 'For the owner', still unapplied at HEAD. Apply them.
2. 060 §5 add: 'if a flush commits nothing (pending with no Ready server), the timer retries with exponential backoff from the debounce (capped) and stops at its deadline instead of re-arming on pending alone; the next edit (`didChange`) or a server becoming Ready (`onReady` flush kick) re-arms it. `next_flush_delay` reports the debounce for overdue pending, never zero.'
3. 060 §6/§7 item (W12.7) amend 'any uri touched by more than one operation' → 'any canonical path touched by more than one operation (URI spelling variants — percent-encoded, localhost, dot-segment, double-slash — collide as at execution; rename claims both sides)'.
4. DEFERRED (unchanged from W12/W13 judgements, none probed with a deterministic repro here): `rename_file` check-then-rename TOCTOU (needs renameat2 NOREPLACE); `uri_index` insert/remove atomicity vs docs; mixed-encoding forget/reopen needs per-server didChange conversion; DocCoords rebuild outside docs lock (opt5, scan/apply-dominated); W13 owner note (b) feature `*_pending` vs `issue()` server/encoding re-pick (`client.rs` feature paths) — needs per-server encoding at issue time. Disagreements: none with findings/fix sketches. Within-sketch choices: implemented floor *and* backoff (sketch said 'or'); deadline re-arm also fires for work due within one debounce window, closing the edit-just-before-final-peek race in the sketch's re-arm rule.
