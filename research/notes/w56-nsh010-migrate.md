# W56 — w56-nsh010-migrate: ADR-0013 fork rebased onto v0.10.0
| | |
|---|---|
| Task | w56-nsh010-migrate |
| Fork / branch | `$HOME/cache/nsh-fork` `scode/shared-document-0.10` (`7a49ab8`, `e660452`, `654a176`; 3 commits over `v0.10.0` `138a434c0`) |
| Upstream / baseline | A = `v0.10.0` `138a434c0`; 0.9 baseline `d972f1e` = W41c A (`research/notes/w41c-nsh-remeasure.md`) |
| Build / box | release, LTO off, codegen-units 16, jobs 4; `CARGO_TARGET_DIR=$HOME/cache/nsh-fork-target` (A target `$HOME/cache/w56-base-target`), Linux x86_64 6-core AMD EPYC 9634, rustc/cargo 1.100.1; builds sequential at >=4 GiB free; every measured run started at 1-min load 2.63-2.93 (<3) |
| Driver / command | `research/probes/w56-nsh010-migrate/w41-replay-w56.rs` (W41c driver, unchanged for 0.10) via `W41_FIXTURES=$HOME/cache/w41-fixtures W41_PART=modes,special,sizes W41_HEADLINE_POS=mid cargo test --release -p nsh-base --test base w41_replay --target-dir <side-target> -j 4 --locked --offline -- --ignored --nocapture`; raw logs `results/`; patches `patches-0.10/` (brief's w41-nsh path not written: user limited scode writes to this probe dir) |
| Headline | 10 MiB/64 B mid, mode 2, 400 edits/cell: CPU s/1000 edits min of 3 paired rounds **32.30 -> 24.78 (x0.77)**; medians **33.38 -> 25.30 (x0.76)**; `acc_bytes/edit` 10,485,760.5 both |
## Findings
- Rebased commits (subject + `(rebased on v0.10.0)`): `7a49ab8` EditBatch (ex `f7aac40`), `e660452` EditorDocument (ex `63adc02`), `654a176` shared `Arc<str>` (ex `390e80a`); `git diff v0.10.0..HEAD` = 6 files, +776/-14.
- Upstream 0.10 changed editor accessibility (`722659d`, #6116: `editor/view.rs:1681,1703,1771,1796` v0.10.0) and programmatic replacement (`c1d653b`, #6239: `editor/controller.rs:526,1443`); `buffer.rs` and `editor/mod.rs` are unchanged, so our public Rust-only APIs are unaffected.
- Patch 3 adaptation: upstream's `document_text` computed now calls `ed.text_shared()` (`editor/view.rs:1681-1687` rebased) instead of `Arc::from(ed.text())`, keeping one cache across layout-only `text_rev` bumps; our `Buffer::text_shared` is `buffer.rs:265`, `Ed::report_text` gate `controller.rs:1702`.
## Conflicts (reset conflict hunk to upstream, re-applied ours)
| Commit | File:line at v0.10.0 | Upstream 0.10 hunk | Our re-applied hunk |
|---|---|---|---|
| `f7aac40` | `tests/base/editor.rs:15-23` | added `EditorPosition` import | kept it + added `EditBatch` |
| `63adc02` | `tests/base/editor.rs:15-23` | `EditorPosition` import | kept it + added `EditorEdit`, `EditorRange`, `EditorPosition` test imports |
| `390e80a` | `editor/view.rs:1768-1778` | `document_text.get()` + `text_selection`/`text_selection_rects` | kept fields; moved shared cache into `document_text` computed (`view.rs:1681-1687`) |
## Tests (rebased branch, clean tree)
- `CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 CARGO_TARGET_DIR=$HOME/cache/nsh-fork-target CARGO_BUILD_JOBS=4 cargo test --release -p nsh-base --lib editor::` -> **764 passed, 0 failed, 24 ignored** (15:05:52).
- `... --test base editor::` -> **489 passed, 0 failed, 3 ignored** (15:11:48); log `results/w56-rebased-tests.log`.
## Paired measurement (10 MiB/64 B, mid row, modes 0-3; A-B-A-B-A-B; 400 edits/cell; CPU s/1000 edits)
| Mode | A rounds r1/r2/r3 | A min / median | B rounds r1/r2/r3 | B min / median | B/A min / median | p50 ms min A -> B |
|---|---|---|---|---|---|---|
| 0 none | 30.58 / 33.95 / 33.45 | 30.58 / 33.45 | 19.68 / 16.15 / 17.25 | 16.15 / 17.25 | 0.53 / 0.52 | 13.41 -> 6.30 |
| 1 selection | 30.90 / 34.98 / 36.45 | 30.90 / 34.98 | 22.65 / 22.53 / 27.45 | 22.53 / 22.65 | 0.73 / 0.65 | 14.11 -> 8.87 |
| 2 onChange | 32.30 / 45.88 / 33.38 | 32.30 / 33.38 | 25.93 / 25.30 / 24.78 | 24.78 / 25.30 | 0.77 / 0.76 | 13.50 -> 9.78 |
| 3 controlled | 48.83 / 45.45 / 41.05 | 41.05 / 45.45 | 30.05 / 33.13 / 31.90 | 30.05 / 31.90 | 0.73 / 0.70 | 17.82 -> 12.23 |
- Loads 1-min start->end: modes A r1 2.82->5.81, B r1 2.93->2.89; A r2 2.89->3.09, B r2 2.70->3.10; A r3 2.63->2.84, B r3 2.84->3.37; specials A 2.84->2.84 / B 2.78->2.78; sizes A 2.78->4.74 / B 2.68->5.48.
- `acc_bytes/edit` = 10,485,760.5 every mode cell both sides (`acc_items/edit` 1.00; `mount_items/edit` 5.0); end loads include test self-load.
## Specials (10 MiB/64 B, mode 2, mid; ms, one paired sample)
| Action | A | B | B/A |
|---|---:|---:|---:|
| 1 MiB paste | 123.87 | 112.97 | 0.91 |
| newline | 16.43 | 14.08 | 0.86 |
| same-length replace | 13.50 | 9.49 | 0.70 |
| 1,000 cursors type+undo | 64.80 | 53.67 | 0.83 |
## Size sweep (mode 2 unless noted; CPU s/1000 edits, p50 ms; A -> B)
| Fixture / row | A cpu / p50 | B cpu / p50 | B/A cpu | acc_bytes/edit |
|---|---|---|---:|---:|
| 128 KiB/64 B mid | 4.20 / 2.31 | 3.03 / 1.56 | 0.72 | 131,072.5 |
| 1 MiB/64 B first / mid / last | 7.00/5.16 · 6.93/2.76 · 5.98/2.23 | 3.53/1.92 · 4.95/1.86 · 5.13/2.05 | 0.50/0.71/0.86 | 1,048,576.5 |
| 1 MiB/64 B mid mode 0 | 5.70 / 2.30 | 5.28 / 1.98 | 0.93 | 1,048,576.5 |
| 10 MiB/1024 B first / mid / last | 27.85/14.13 · 31.88/15.77 · 43.20/19.97 | 21.13/10.86 · 18.00/8.62 · 19.28/9.29 | 0.76/0.56/0.45 | 10,485,760.5 |
| 10 MiB single line mid | 388.95 / 195.86 | 342.88 / 175.51 | 0.88 | 10,485,760.5 |
- Size sweep one paired round A-B, start loads 2.78 / 2.68; `acc_items/edit` 1.00; 10 MiB/1024 B last row `mount_items/edit` 113 both sides.
## 0.9 -> 0.10 baseline delta (W41c d972f1e A vs this run's v0.10.0 A; not re-built here)
- A min (0.9 -> 0.10) modes 0-3: 36.38->30.58, 37.55->30.90, 36.70->32.30, 58.30->41.05 (x0.84/0.82/0.88/0.70); medians 38.30->33.45, 37.95->34.98, 39.40->33.38, 58.30->45.45 (x0.87/0.92/0.85/0.78). 0.10 lowered the baseline; cross-session (W41c earlier same box) so exact percentages are **assumed** noise-limited, direction consistent in all 4 modes.
## Benefits Supercode (v0.10.0)
| Feature (commit/PR) | What it gives us | Which ADR/PRD/wave changes | Confidence |
|---|---|---|---|
| `722659d` #6116 editor accessibility value (`editor/view.rs:1681-1773,1796`) | full document + UTF-16 selection + clipped visible-row rects; our patch 3 shares its text cache | ADR-0013 accessibility fallback; W56 migrate; PRD100 input/screen-reader path | high (code+tests in repo) |
| `c1d653b` #6239 programmatic replacement (`editor/controller.rs:526,1443`) | `set_text`/controlled `value` resets completions/snippets/history/marks/search/folds and reports derived state | ADR-0013 document edits; W56 migrate | high (upstream tests) |
| `7bfe3d5` #6113 row tokens/styles + `48d0e80` #6179 equal-text layout reuse (`editor/state.rs:1123`; `core/mod.rs:14517`, `text.rs:1632`) | cuts per-row editing/text typesetting CPU; matches lower 0.10 A baseline above | PRD 080 editor perf; ADR-0013 typing budget | medium-high (code; baseline delta cross-run) |
| `143d97f` #6257 reactive batch/linked signals/async computed + Loading (`reactive.rs:1847`) | coarser JS-native updates and less manual loading state in UI/reactivity work | PRD 080 reactive UI; W56 web/reactive wave | high (code; not measured here) |
## Risks / breaking
| Risk / break | Evidence | Mitigation / owner note |
|---|---|---|
| Future merges conflict in 0.10 accessibility computed/binding (`editor/view.rs:1681,1771`) | conflict hunk above; patch 3 adapted to `document_text`/`ed.text_shared()` | keep patch 3 small; re-check on next upstream editor accessibility/selection change |
| 0.10 baseline lower than W41c makes patch ratio smaller (mode 2 x0.63 on 0.9 -> x0.77 on 0.10) | `w41c-nsh-remeasure.md` vs paired table above | acceptance target should use 0.10 A; absolute B also differs cross-session (`assumed` noise) |
| Patch 3 still ships full accessibility `Arc<str>` each revision (`acc_bytes/edit` = 10 MiB; step 3 snapshot not done) | all paired cells 10,485,760.5; W41 notes step 3 pending | step 3 snapshot remains next lever; cache only removes duplicate flatten |
| Brief patch path `research/probes/w41-nsh/patches-0.10/` not written | user instruction limited scode writes to `research/probes/w56-nsh010-migrate/**` | patches exported to allowed `research/probes/w56-nsh010-migrate/patches-0.10/` |
## For the owner
- Pin `v0.10.0` `138a434c0` + `scode/shared-document-0.10` `654a176` (3 commits); adopt basis is 0.10 baseline.
- Upstream PR split unchanged in structure: 3 standalone/stacked commits; patch 3 now also depends on 0.10's `document_text` computed in `view.rs:1681`.
- Accept measurements on 0.10 baseline (mode 2 x0.77 min/x0.76 median; 0.10 lowered A vs W41c); decide whether to re-run a 0.9 control before citing absolute B.
