# W9-review — re-check scode-workspace + scode-index after the W8 fix wave
| Status | Done — **CHANGES NEEDED** (0 critical / 2 high / 3 medium / 7 low) | Owner | W9 agent | Last updated | 2026-12-14 | Depends on | `W7/W8-review-ws-index.md`, PRD 090, ADR-0008/0010, `SaveWatch.tla` |
Method: read every source/test/bench file in both crates; `cargo test -p` both (78 + 19+1+1+14, rss ignored PASS 38.3 MiB), clippy `-D warnings` default + index `--no-default-features` clean, suites 5x `--test-threads=32` green, `cargo test --workspace` 440 passed / 0 failed / 3 ignored; release fuzz scratch under `$HOME/cache/w9-ws-index` (deleted after): encoding/SaveWatch/coalesce/JSONC/index-query timed loops + targeted probes; transcribed-replica timing for the index coalescer; Divan reruns vs W8 table.
## Fix verification (W7 finding -> merged code)
| Finding | Verdict | Evidence (`file:line`, committed test) |
|---|---|---|
| H1, M5, L2, L5, L8 | VERIFIED | `trust.rs:66` deepest-ancestor canonicalisation, test `trust.rs:331` both spellings; `settings.rs:400` staged unknowns, test `:789`; `fs.rs:511` dangling-link resolve (depth 40), test `:1278`; `lib.rs:237`+`fff_engine.rs:928` token unregister; `session.rs:214/302` corrupt-not-lossy + clamp, `settings.rs:284` lossy warning, tests pass |
| H4 | VERIFIED | `ignore_engine.rs:332` OS debouncer on canonical root, no polling; probe below (subscribe/idle/delivery) |
| M1, M2, M3, M4 | VERIFIED | `backup.rs:34/259` recorded mtime+hash, injected-mtime test `:412` (no sleeps); `ignore_engine.rs:108` hidden(false)+skip dirs, fff supplement `fff_engine.rs:67`, tests `index_integration.rs:386/417` files=3, secret absent; Drop `fff_engine.rs:914`/`ignore_engine.rs:441`, tests assert registry-empty/cancelled; pre-count `fff_engine.rs:198/305` + monitor `:402`, probe files=50 capped (committed test bound `<10000` weaker than exact) |
| L1, L3, L4, L7 | VERIFIED | `fs.rs:850` symlink flag via symlink_metadata, test `:1262` (dangling residual LOW-5); `scode-index/watch.rs:12` aligned rules, tests `:183-207`; saturating folds `ignore_engine.rs:410`/`fff_engine.rs:839` (fff fold inspection only, ignore has test `:741`); bench `Samples` per-bench, labels correct in rerun output |
| H3 (timing) | VERIFIED | `watch.rs:240` tombstone Coalescer; fuzz 10k create+delete pairs 4.68 ms, Divan bench (5k pairs) 1.55 ms — correctness defects are MEDIUM-1 |
| H2 | WEAK | `encoding.rs:274` scored candidates + `:387` full-validity UTF-8 gate; committed tests `:755/:818` pass but fuzz failure categories remain non-zero (HIGH-1) |
| M6 | WEAK | `ops.rs:83` exclusive create_new + `:131` rmdir-only rollback, tests `:399/:459` pass; trash reservation `fs.rs:301` has only a white-box helper test (`:1297`); file-rollback TOCTOU residual LOW-2 |
| M7 | WEAK | `save.rs:147/228/237` deleted/reload gates, tests `:637/:653` pass for dirty cases; clean-deleted consent dead-end is MEDIUM-2 |
| L6, L9 | DEFERRED (stands) | `trust.rs:152` corrupt trust.json -> Err fail-closed (test passes; ADR-0008 carve-out still pending); fff lock coupling retained, no deadlock in 5x32 runs or lock-order audit |
## Findings
### HIGH
HIGH-1 (H2 remains) No-BOM UTF-16 misdetection: `encoding.rs:274` margins (beat other endianness +0.15, single-byte +0.35 on per-char plausibility means) and `:187` sniff. Fuzz: A1 anchored-mixed no-BOM fails 1.13% (13,692 of 3,032,351 A1 incl. BOM/UTF-8 controls), pure-CJK 458,784/607,041 (75.6%), pure-emoji 357,543/606,617 (58.9%), short pure-CJK (len<=16) 32/32, CJK-dominant ~4095-unit texts 34/34 (all offsets — not a sample-straddle effect), Latin-1 bytes falsely detected UTF-16 lossy 6,704/607,718 (1.10%). Repro: UTF-16BE-noBOM of `好wあ😀い³` decodes as Guessed windows-1252 mojibake; misdecoded CRLF UTF-16 re-encodes with rewritten EOLs (W7 H2 harm). Fix: byte-statistics discriminator (high-byte histogram concentration, surrogate-error asymmetry, control fraction of the single-byte decode) instead of plausibility means. Brief's "W7-failed categories must be 0" is not met.
HIGH-2 Index coalescer quadratic: `scode-index/watch.rs:12` linear `find` + `out.remove`/`retain` per event (`:28/:98`), no tombstones. Transcribed-replica timing (release): 10k create-then-delete-all 6.31 s, 5k pairs 1.47 s, 10k create-only 6.19 s — vs workspace tombstone coalescer 4.68 ms / 2.78 ms on identical inputs. Runs on the 75 ms bridge thread (`lib.rs:252`): a burst stalls delivery seconds (>90x the 16 ms budget at 5k pairs). Fix: port the workspace slots+index+tombstone Coalescer.
### MEDIUM
MEDIUM-1 Workspace coalescer correctness (`watch.rs:324` Created arm, `:299` repath): (a) `Renamed(a->b)+Created(a)` -> `[Renamed]` only — a new file at the rename source is dropped (Modified arm has the recreate-at-source case, Created arm lacks it; the index coalescer handles it correctly, and the real OS-watcher probe delivered it); (b) rename-back chains emit malformed `Renamed(d->d)` (old==dest) in 445,149/8,465,056 fuzz sequences (5.3%); (c) dense rename-overwrite chains: existence divergences vs simulated FS truth 3,685,295/8,465,056 seqs (43.5%). Fix: mirror recreate-at-source in the Created arm; guard repath old==new (net Modified/drop); tombstone the other slot sharing dest/source keys on replace.
MEDIUM-2 SaveWatch clean-deleted consent dead-end: `save.rs:215` `keep_mine` requires the `conflict` flag, but clean `deleted_on_disk` (`:204`) doesn't set it, while `save` (`:147`) requires `consented` when deleted. Sequence clean-delete -> type -> keep_mine (no-op) -> save `E_CONFLICT` forever; Reload is the only exit and discards edits. Fuzz vs intended oracle (TLA + deleted gate): this is the sole first-divergence class (5,560,352 seqs; other classes 0; invariants 0 fails / 1.31e9 steps). Fix: `keep_mine` consents when `conflict || deleted` (matches W8's proposed TLA amendment).
MEDIUM-3 Trust through a not-yet-created symlink (`trust.rs:66` canonical_ish): grant via `futurelink/inner` before the link exists is lost after link creation (fail-closed); revoke via `futurelink2/inner` before the link exists is lost -> `is_trusted(real4/inner)=true` under a trusted parent (fail-open). The W8 H1 repro (symlink already exists) passes. Fix: re-canonicalise stored decision keys at query time (decisions are few) or resolve remainder components that have since become symlinks; document the residual race.
### LOW
LOW-1 Backup same-tick false positive (`backup.rs:259-283`): crash after a successful save but before `mark_saved`, same tick -> pre-save backup offered; restoring reverts saved content (user-confirmed only). Fix: record post-save hash in `mark_saved`, suppress offer when doc hash equals it.
LOW-2 Ops rollback (`ops.rs:147`): file branch still metadata-check-then-remove (TOCTOU; dir branch is atomic); non-empty-dir keep sets `rolled_back=true` before returning Err (`:131-140`) so a retry silently returns Ok. Fix: set `rolled_back` only on terminal paths consistently.
LOW-3 Fff supplement merge (`fff_engine.rs:761-765`): supplement appended after fff pagination at the same `limit`, then sorted across incommensurate scales (fuzz pairs show fff scores 32-122 vs ignore-scorer ~9) — dotfile hits are starved whenever fff fills the limit. Fix: over-fetch and/or rank-normalize supplement scores (owner call).
LOW-4 `open_best` engine id (`lib.rs:350`): over-cap `FffIndex` delegates to `IgnoreIndex` (`stats.engine=Ignore`, confirmed in cap probe) but `open_best_inner` returns `EngineId::Fff`. Fix: derive the returned id from the delegated engine/stats.
LOW-5 `LocalFs::metadata` dangling symlink (`fs.rs:850`): `fs::metadata` fails NotFound before the symlink-flag read, so dangling links error instead of reporting `is_symlink` (L1 fix covers resolvable links). Fix: NotFound fallback to `symlink_metadata`.
LOW-6 `TrustStore::load` (`trust.rs:152`): stored path strings inserted verbatim without re-canonicalisation; retargeted symlinks/moved workspaces leave stale keys. Fix: `canonical_ish` each loaded key.
LOW-7 `stats()` O(n) in both engines (`ignore_engine.rs:401`, `fff_engine.rs:814`; W7 L9 deferred stands): recount+resum per call; search holds read locks across scoring (no deadlock found). Fix: maintain files/dirs/bytes atomics at flush time.
## Fuzz (release scratch, deleted after; 0 panics in every category)
| Category | Cases | Failures |
|---|---|---|
| Encoding A1 anchored mixed UTF-8/UTF-16±BOM | 3,032,351 | 13,692 (no-BOM subset 1.13%) — HIGH-1 |
| Encoding A2 pure-CJK / A3 pure-emoji no-BOM UTF-16 | 607,041 / 606,617 | 458,784 (75.6%) / 357,543 (58.9%) — HIGH-1 |
| Encoding A4 Latin-1 bytes / A5 EOL styles / A6 random-bytes lossy-gate | 607,718 / 1,212,822 combined A5+A6 | 6,704 (1.10% false UTF-16) / 0 / 0 |
| SaveWatch vs intended oracle (incl. reload-when-clean, save-while-deleted) | 84,446,265 seqs / 1,308,998,506 steps | step divergences 35,892,873, first-divergence ALL MEDIUM-2 class; invariant fails 0 |
| Workspace coalesce vs FS simulation (10k-pair timing 4.68 ms < 16 ms) | 8,465,056 seqs | existence divergences 3,685,295 (43.5%); self-rename seqs 445,149 — MEDIUM-1 |
| JSONC mutations (+ depth-5000 probe) | 16,689,773 | panics 0, config validate fails 0 |
| Index queries x2 engines (order/limit/determinism/exists/dup) | 18,348 + 25,902 queries | 0 violations with corrected order oracle (first full-run "order" flags were an inverted oracle in my harness; pairs rechecked) |
| Trust symlink targeted | 7 cases | 5 pass; unborn-symlink grant+revoke fail — MEDIUM-3 |
| IgnoreIndex OS watcher, 30k tree (H4) | subscribe 18-40 ms; idle 10 s CPU 0.2-0.5% of one core | create/rename/delete/recreate-at-source all delivered |
| Fff cap monitor (20k files, cap 50) | files=50, capped=true, hits=10, warning present | pass (engine-id mismatch = LOW-4) |
## Benches (Divan medians, W8 -> W9; >20% flagged)
| Bench | W8 | W9 | Verdict |
|---|---|---|---|
| save_1mb_ack | 4.51 ms | 4.88 ms | ≤20 ms PASS |
| detect 1MiB utf8 / utf16le | 22.0 µs / 1.60 µs | 27.1 µs / 2.20 µs | ≤2 ms PASS; +23%/+37% flagged* |
| decode_1mb_utf8 / settings_load_jsonc / session_100_tabs | 2.379 ms / 1.9 µs (W7) / 92 µs (W7) | 2.534 ms / 1.89 µs / 66.0 µs | PASS |
| watcher_coalesce_batch / create_delete_all (5k-pair bench) | 123.5 µs / 1.944 ms | 112.7 µs / 1.552 ms | ≤16 ms PASS |
| read_100b / read_100mib | 5.50 µs / 95.99 ms | 7.29 µs / 96.79 ms | +32% flagged* on 100B |
| index_100k_warm open+wait | 260.3 ms | 254.7 ms | ≤2 s PASS |
| quick_open fff p50/p95 / ignore p50/p95 (100k) | 4.01/6.43 ms / 3.44/4.67 ms | 4.62/7.86 ms / 4.31/5.83 ms | ≤50 ms / <150 ms PASS; +15-25% flagged* |
| watch_subscribe_ignore_100k / rss_200k | 77.55 ms / 32.1 MiB | 77.23 ms / 27.3 MiB bench-delta (38.3 MiB ignored-test delta) | subscribe PASS; ≤80 MB PASS (method variance noted) |
*Flagged moves are small-absolute (µs / a few ms vs 50-150 ms budgets) and within cross-run box variance; no budget exceeded.
## Ranked optimizations (estimates labelled)
1. Encoding discriminator (HIGH-1): high-byte concentration + surrogate asymmetry + single-byte control fraction; prove with detect benches + A1/A2/A4 fuzz rates (prototype unmeasured).
2. Port tombstone Coalescer to scode-index (HIGH-2): measured 4.68 ms (workspace) vs 6.31 s (index replica) on identical 20k-event burst.
3. Workspace coalescer: Created-at-source case + self-rename guard + dest-slot tombstone on overwrite (MEDIUM-1 targeted cases -> pass).
4. `keep_mine` consent on deleted (`save.rs:215`, one condition; MEDIUM-2).
5. Trust query-time re-canonicalisation of stored keys (MEDIUM-3; decision counts small, cost est. <10 µs/query, unmeasured).
6. Merge M4 pre-count into the supplement walk (index_100k_warm 254.7 ms carries W8's +36% pre-count tax; est. 20-30% open saving, unmeasured).
7. O(1) stats atomics at flush (LOW-7; W7 measured 162 µs ignore / 114 µs fff per stats call at 100k).
## Owner notes
- Still unapplied from W8 proposals: ADR-0010 cap/dotfile/notify-dep recording, PRD 090 §7 scored detection + §3 adversarial coalesce budget, ADR-0008 trust.json fail-closed carve-out (W7 L6), `SaveWatch.tla` Deleted action (Rust is stricter than the TLA; MEDIUM-2 fix aligns with the W8 proposal).
- Claims re-verified: suite counts (78 workspace; 19+1+1+14 index + rss ignored PASS; 440 workspace-wide), clippy clean under both feature sets, banned-dependency grep empty (own-crate lines only), no `unwrap`/`expect`/`panic!` outside `cfg(test)` except the intentional self-test panic (`fff_engine.rs:557`).