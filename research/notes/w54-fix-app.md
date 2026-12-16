# W54 — `w54-fix-app`: the W53 app findings (atomic mark-saved, parent-dir RO watch, open/dirty honesty, root-bounded pairing, bounded listing, null prepare)

| | |
|---|---|
| Status | DONE — 8/8 fixed, 0 partial, 0 deferred, 0 reverted |
| Owner | w54-fix-app agent (orchestrator t5g) |
| Last updated | 2026-12-16 |
| Depends on | `research/briefs/W54-fix-app.md`, `research/notes/w53-review-app.md`, `research/probes/w53-review-app/` (incl. the `process_fs_event` seam copy), `research/notes/w51-fix-app.md`, `research/notes/w52-fix-pairing.md`, `docs/adr/0013-shared-editor-document.md`, base `8ce4a92` |

Method: every row was run red-first on the reviewer's probe against the pre-fix tree (`8ce4a92`, crates identical to the audited
`77cc4bc`): `research/probes/w53-review-app/logs/probe-w54-red-8ce4a92.txt` — **51 PASS / 12 FAIL / 17 INFO** (the reviewer's 8 FAIL
plus the three probe-side expectations this fix adds, below). Then W53-01 first, the rest in order, and the probe rebuilt against the
final tree three times: **63 PASS / 0 FAIL / 17 INFO** each (`logs/probe-w54-green.txt` is the last run). The 12 integration tests
(`crates/scode-app/tests/w54_fix_app.rs`) were also run on the pre-fix tree: **5 passed / 7 failed** (`red-crate-w54.txt`), 12/0 on the
final tree. Guards: `CARGO_TARGET_DIR=$HOME/cache/w54-fix-app-target`, `TMPDIR=$HOME/cache/tmp`, `CARGO_BUILD_JOBS=3`, every cargo
gated on no sibling cargo/rustc and ≥ 3 GiB `MemAvailable` (observed 6.1–6.5 GiB), one cargo at a time, no subagents. Logs
`$HOME/cache/w54-logs/*.txt` (scratch, not committed; lines quoted here).

Probe-side expectation changes (all red on `8ce4a92`, green on the final tree; `research/probes/w53-review-app/README.md`):
the 100k late-pair check now asserts the brief's budget (`inject <= 10 ms` per missing doc, `<= 200 ms` for 20; it passed pre-fix at
266 ms / 4.7 s against the old 2 s / 30 s limits); `prepnull-rename` (the W48 fake server with `FAKE_PREPARE=null`) asserts the
W53-08 contract and the W48 line `attack-w51-rename-stops-on-not-renameable-prepare-no-frame` gained the `null` mode; the fresh
shared-open check asserts the fixed contract — conflict visible at open, save before KeepMine `E_CONFLICT` with the disk untouched,
KeepMine + Save `Ok((true, true))` — because the reviewer's `Ok((true, false))` is not a state SaveWatch allows
(`NoUnconsentedOverwrite: lastOverwrote => lastConsented`), and `DocFileState::save` refuses while a conflict is visible.

## Rows

| id | sev | fix (file:line, final tree) | red on pre-fix → green (probe; crate test) |
|---|---|---|---|
| W53-01 | medium | One atomic read everywhere a shared doc was marked saved. `crates/scode-app/src/state.rs:470` `DocumentRef::mark_saved_current(rev)`: headless → `ShadowDoc::mark_saved`; shared → `note_saved(rev)` only while `source.revision() == rev` (a revision the owner moved past meanwhile is never marked saved; returns whether it was). Save: `project.rs:443-445` `save_locked` takes one `snapshot()` and writes `snapshot.text()` with `revision = snapshot.revision()`; `:480` `mark_saved_current(rev)` after the write (a keystroke during the write leaves the doc dirty); same shape in `save_as` (`gaps.rs:422`, `:460`). Resync: every caller marks the revision the sink applied, `delta.to`, not a later `revision()`: watcher reload `poll.rs:421`, `settle_deleted_after_repath` `poll.rs:165`, `reopen_with_encoding` `gaps.rs:588`, backup restore `gaps.rs:773`; the `DocumentReloaded` event carries `delta.to` too. The `pending()` refusal after the drain in `save_locked` is kept (it still guards the headless echo case) | probe `attack-w51-save-marks-a-revision-saved-…-between-text-and-revision-read`: `fired=1 dirty=false fake="MORE TYPED base\nX" disk="MORE TYPED base\n" saved_rev=Revision(3) rev=Revision(3) report_rev=Revision(3)` → `dirty=true saved_rev=Revision(1) rev=Revision(3) report_rev=Revision(2)`; `attack-w51-clean-reload-marks-…-after-the-sink-edit`: `fired=1 dirty=false fake="two\nX" disk="two\n" saved_rev=Revision(2)` → `dirty=true saved_rev=Revision(0) rev=Revision(2)`. Crate: `w53_01_save_marks_saved_…` `(Revision(3), 16)` → `(Revision(2), 16)`, `("MORE TYPED base\nX", Revision(1), true)`; `w53_01_clean_reload_…` `Revision(2)` → `Revision(1)` |
| W53-02 | medium | `crates/scode-workspace/src/watch.rs:1064` `Watcher::new_single_file(file, excludes)` watches the parent directory non-recursively (`build(parent, NonRecursive)`, `:1096`) and `convert` keeps only events naming the file (`:1167`, `only: Option<PathBuf>` `:1050`, `Watcher::only()`); `crates/scode-app/src/intel.rs:811` uses it for the detached RO doc (the install-time reconcile of W48-06 is unchanged). App side, the `Renamed` arm with a doc at the destination (`poll.rs:756-768`) now runs the content observation (`doc_content_observed`, `poll.rs:302`, extracted from the `Created | Modified` arm unchanged) before the `FileChanged`: an atomic replace arrives as `Renamed(tmp -> file)`, and the own-save echo takes its hash-equal branch | probe `attack-w51-detached-ro-sees-atomic-replace-and-later-writes`: `after_atomic_replace=("v1\n", Some(Clean)) events=[FileChanged] after_v3=("v1\n", Some(Clean)) events=[]` → `("v2\n", Some(Clean)) events=[DocumentReloaded { rev: Revision(1) }]`, `("v3\n", Some(Clean)) events=[DocumentReloaded { rev: Revision(2) }]`. Crate: `w53_02_detached_ro_sees_atomic_replace_and_later_writes` `("v1\n", Some(Clean))` → `("v2\n", Some(Clean))`; watch.rs `single_file_watcher_reports_only_its_file_and_survives_an_atomic_replace` |
| W53-03 | low | `crates/scode-app/src/project.rs:249-258`: the in-place conversion converts only when the editor snapshot equals the mirror text **and** (the mirror is clean **or** the source reports dirty); otherwise `E_CONFLICT` "open document has unsaved changes the editor does not own", nothing mutated | probe `attack-w51-shared-open-over-dirty-headless-with-equal-text-keeps-dirty`: `opened=Ok(DocHandle(1)) dirty=false` → `opened=Err(Conflict) dirty=true`. Crate: `w53_03_shared_open_over_dirty_headless_…` `Ok(DocHandle(1))` → `Err(Conflict)`, headless kept; control `w53_03_control_…_with_dirty_editor_converts` green on both trees |
| W53-04 | low | `crates/scode-app/src/state.rs:123` `external_write_without_reload(entry, hash, mtime)`: `disk_rev += 1`, `disk_hash`/`disk_mtime` recorded, `conflict = true`, `consented = false`, no rebase — the state an external write under a dirty buffer produces, so KeepMine is the only route to a save and that save reports the overwrite. Used in the two refused-clean-reload arms: `poll.rs:170` (`settle_deleted_after_repath`) and `poll.rs:428` (watcher reload) — the brief names the second; the first is the same code and the same defect. Implemented in `scode-app` on the public `DocFileState` fields (as the surrounding `poll.rs` code already does); `DocFileState`/`SaveWatch.tla` untouched | probe `attack-w51-keepmine-save-after-refused-clean-reload-reports-the-overwrite`: `before=Some(ChangedOnDisk) saved=Ok((false, true)) disk="one\n"` → `Ok((true, true))`; `attack-w51-refused-clean-reload-keeps-base-revision-behind-…`: `after_reject mirror_rev: 1, saved_rev: 1, disk_rev: 1, base_rev: 1 … saved=Ok((false, true))` → `mirror_rev: 0, saved_rev: 0, disk_rev: 1, base_rev: 0, conflict: true … Ok((true, true))`. Crate: `w53_04_keepmine_save_after_refused_clean_reload_…` `Ok((false, true))` → `Ok((true, true))` |
| W53-05 | low | `crates/scode-app/src/project.rs:338-381`: at a fresh shared open of an existing file the editor text and the disk bytes are compared EOL-normalized (`normalize_eol_text` on both sides; lossy text for binary docs); different → `external_write_without_reload` on the new entry plus `AppEvent::Conflict{ChangedOnDisk}`, so the banner shows from the first frame and a save needs KeepMine. Equal → `Clean` (unchanged); a new file stays `Clean`. The comparison is made for clean and dirty sources alike (the brief's row: "different → conflict view so the user decides"): the app cannot know which disk revision an editor buffer was based on, so any difference is surfaced rather than guessed | probe `attack-missed-fresh-shared-open-over-a-clean-editor-buffer-that-differs-from-disk`: `conflict_at_open=Some(Clean) save_after_typing=Ok((false, false)) disk_after_that_save="Tb typed\n"` → `Some(ChangedOnDisk)`, `Err(Conflict)`, disk `"b\n"`; `attack-missed-keepmine-save-after-fresh-shared-conflict-reports-the-overwrite`: `Ok((false, false))` → `Ok((true, true)) disk="Tb typed\n"`. Crate: `w53_05_fresh_shared_open_…` `Clean` → `ChangedOnDisk`, refused save, `(true, true)`; controls equal text and CRLF disk / LF buffer stay `Clean` |
| W53-06 | low | `crates/scode-app/src/poll.rs:58-93` `find_late_pair(state, root, missing)`: the ancestor walk stops at the project root (`:66`, never the root's parent, never a path outside the root). A missing root in the vanished-doc branch emits `RescanNeeded` next to the `DeletedOnDisk` (`:321-337`); an injected/observed `Renamed(root -> …)` (or of an ancestor of the root) marks every doc of the project whose path is missing `DeletedOnDisk` and emits `RescanNeeded` instead of re-pathing outside the root (`:452-484`) | probe `attack-w52-rename-of-the-project-root-does-not-repath-docs-outside-the-root`: `path=…/proj_r/x.rs starts_with_root=false` (`save=Ok(10) api_rename=Err(Permission)`) → `…/proj/x.rs starts_with_root=true` (`conflict=DeletedOnDisk save=Err(Conflict) api_rename=Err(Permission)`). Crate (`poll.rs` `w54_tests`): `w53_06_rename_of_the_project_root_…`, `w53_06_injected_rename_of_the_root_…`; control `w53_06_control_rename_of_a_folder_inside_the_root_still_repaths` |
| W53-07 | low | `crates/scode-workspace/src/fs.rs:195` `BoundedDirListing { entries, truncated }` and `:246` `FileSystem::read_dir_bounded(path, max_entries)` (default: `read_dir` then truncate, for foreign impls); `LocalFs` (`:944`) and `FaultInjectingFs` (`:1089`) stop after `max_entries + 1` entries while iterating, unsorted. `poll.rs:72-79` uses it with `LATE_PAIR_MAX_DIR_ENTRIES`; a truncated listing never pairs (the pre-fix rule, now enforced before the work). **Budget, method, fallback:** ≤ 10 ms per missing doc on a 100 021-entry directory under the state lock; measured by the probe's `timed_inject` (release): **0.58 / 0.58 / 0.66 ms** per doc, 9.4–13.0 ms summed over 20 missing docs (pre-fix 266 ms / 4.7 s; the W52 budget line "bounded by 1000 entries, measured at 121" now holds at 100k too). Fallback: > 1000 entries → no pairing, `DeletedOnDisk` stands, as before | probe `attack-w52-late-pair-bounded-on-100k-entry-directory`: `single=265.995821ms budget=10ms twenty_docs_summed=4.73501195s` → `single=658.459µs … summed=13.05ms`; `attack-w52-late-pair-bound-edge-1000-pairs-1001-does-not` green on both trees (1000 pairs, 1001 does not). Crate: fs.rs `read_dir_bounded_stops_at_the_bound_without_materialising_the_rest`; `poll.rs` `w53_07_late_pair_scan_uses_the_bounded_listing` (a `FileSystem` whose `read_dir` panics: exactly one bounded listing per missing doc) |
| W53-08 | low | `crates/scode-lsp/src/client.rs:867-874`: a `null` `prepareRename` result decodes as not-renameable — `E_LSP` "prepareRename: position is not renameable (server returned null)" with detail `textDocument/prepareRename returned null` — in `prepare_rename` and in `rename`, so no rename frame is sent (the `false` / `defaultBehavior: false` handling of W48-08, extended to `null` per the brief's owner decision); the `prepare_rename` doc no longer lists `null` as a fallback case | probe `prepnull-rename` (new mode) and the W48 line with the `null` mode added: `mode=null prepare_frame=true rename_frame_sent=true prepare=Ok(None) rename=Err(Parse "rename response: null result")` → `rename_frame_sent=false prepare=Err(Lsp …) rename=Err(Lsp …)`; `false`/`objfalse`/`true`/`objtrue`/`range` unchanged. Crate: `decode_prepare_rename_null_is_not_renameable` (the old unit assertion `null → Ok(None)` is replaced by it) |

W53-01 callers also covered beyond the brief's list: `save_as` (`gaps.rs:422-460`) had the same `text()`/`revision()`/`mark_saved(rev)` shape.
Not changed (same class, not a `mark_saved`): `repath_doc` (`poll.rs:273-274`) and `rename_file` (`project.rs:1569-1571`) still read text
and revision in two calls for the LSP re-open/realign only.

## Verification (final tree)

| Check | Result |
|---|---|
| `cargo fmt --all -- --check` | exit 0 (re-run after the last edit) |
| `cargo clippy --workspace --all-targets -- -D warnings` | exit 0, 0 warnings. First attempt exit 101: two lints in the new `watch.rs` test (`unused_mut`, `redundant_closure`), fixed; two clean re-runs |
| `cargo test -p scode-app -p scode-index -p scode-workspace -p scode-lsp --all-targets` | **492 passed / 0 failed / 5 ignored** (run twice; the second on the final tree after the clippy fix in the `watch.rs` test) |
| same `-- --ignored` | **5 passed / 0 failed**, twice (app real rust-analyzer 3.9–4.1 s, w32 100k list 5.2–5.5 s, index `fff_stats_bytes_refresh_after_ttl_w14l1`, `rss_200k_within_80mb`, lsp real server 3.1 s) |
| `conformance_fake_passes` (`tests/w43_shared_doc.rs`) | ok (in the run above) |
| W53 probe rebuilt against the final tree (release), three runs | **63 PASS / 0 FAIL / 17 INFO** each (`logs/probe-w54-green.txt`); `prepnull-rename` exit 0 (`logs/probe-w54-prepnull-green.txt`; red on `8ce4a92`: `logs/probe-w54-prepnull-red-8ce4a92.txt`) |
| Operation-model fuzz (harness `$HOME/cache/w54-fuzz` = the W51/W52 harness repointed, release, seed 20261215) | canonical trials 0–16: **17 trials / 578 ops / 0 violations / 165.3 s**; extended trials 17–29: **13 trials / 442 ops / 0 violations / 127.0 s** (≥ 120 s); per-op counts of the canonical run identical to W51/W52 (`edit=44 save=44 ext_write_same=68 ext_write_changed=58 ext_delete=45 ext_recreate=44 ext_rename_file=40 api_rename_file=48 folder_rename=42 keep_mine=50 reload=35 edit2=60`) |
| `cargo test --workspace --no-fail-fast` | **878 passed / 0 failed / 6 ignored** = HEAD 859 (W53 note) + 19 new (12 integration, 4 `poll.rs` `w54_tests`, fs.rs 1, watch.rs 1, client.rs 1), exit 0 |

New tests: 19. Not run: TLC (`specs/tla/` is unchanged — `DocFileState` and `SaveWatch.tla` untouched; the new app-level transition is
composed of public `DocFileState` fields and satisfies its three invariants by construction: clean buffer → `ConflictVisible` vacuous,
`last_overwrote` only set by `save` after `keep_mine`).

## Files changed

| File | Change |
|---|---|
| `crates/scode-app/src/state.rs` | `DocumentRef::mark_saved_current`; `external_write_without_reload` |
| `crates/scode-app/src/project.rs` | `save_locked` atomic snapshot + `mark_saved_current`; W53-03 dirty guard on conversion; W53-05 disk comparison + conflict at fresh shared open |
| `crates/scode-app/src/poll.rs` | `find_late_pair(state, root, missing)` root-bounded + bounded listing; `doc_content_observed` extracted (used by `Created | Modified` and the destination-`Renamed` arm); `mark_saved_current(delta.to)` on both reload sites; refused clean reload → `external_write_without_reload`; root rename → `RescanNeeded`/`DeletedOnDisk`; `w54_tests` (4 tests) |
| `crates/scode-app/src/gaps.rs` | `save_as`, `reopen_with_encoding`, backup restore: snapshot read + `mark_saved_current(delta.to)`; `normalize_eol_text` `pub(crate)` |
| `crates/scode-app/src/intel.rs` | detached RO watch → `Watcher::new_single_file` |
| `crates/scode-app/tests/w54_fix_app.rs` | 12 integration tests |
| `crates/scode-workspace/src/fs.rs`, `lib.rs` | `BoundedDirListing`, `FileSystem::read_dir_bounded` (default + `LocalFs` + `FaultInjectingFs`), unit test; re-export |
| `crates/scode-workspace/src/watch.rs` | `Watcher::only`/`new_single_file`/`build`; `convert` filter; unit test |
| `crates/scode-lsp/src/client.rs` | `decode_prepare_rename`: `null` → `E_LSP`; doc; unit test |
| `research/probes/w53-review-app/` | probe-side expectations (README), `prepnull-rename` mode, logs `probe-w54-{red-8ce4a92,green,prepnull-red-8ce4a92,prepnull-green}.txt` |

Outside the header's file list, because the rows require it: `crates/scode-workspace/src/fs.rs` (+`lib.rs` re-export) for W53-07 — the
row's fix ("stream `read_dir` with the bound applied while iterating") cannot be done in `scode-app` over the `FileSystem` trait — as
one defaulted trait method plus the `LocalFs` override (every existing implementor keeps compiling and semantics). W53-04 stayed in
`scode-app` (no `save.rs` change). `scode-proto/src/document.rs` is untouched: `DocumentSource::snapshot()` already carries text and
revision of one version, so no `with_snapshot` was needed. No `docs/` edits. Comments: one `why:` line added (`poll.rs:760`, the
debouncer's `Renamed(tmp -> file)` shape for atomic replaces); the `pub` doc comments the crates' `deny(missing_docs)` requires are the
only other additions; existing comments left as found (the extracted function carries its original comments unchanged).

## For the owner

1. **W53-05 contract as implemented:** a fresh shared open of an existing file whose bytes differ from the editor text opens with
   `Conflict{ChangedOnDisk}` (event emitted, banner from the first frame); Save is refused (`E_CONFLICT`) until KeepMine, then reports
   `overwrote_external = true, consented = true`. This holds for dirty editor buffers too — the app cannot tell an editor buffer's
   base revision from `DocumentSource`, so "different" is surfaced rather than guessed. If a dirty-buffer fresh open over a changed disk
   should stay `Clean` (the reviewer's clean-only reading), the change is one condition (`project.rs:338`); no test depends on it.
2. **W53-02 shape:** the detached RO document is watched through its parent directory, filtered to its path (`Watcher::only()`), so
   sibling activity costs nothing in events; the default ignore names still apply to the file's own path (as before with the inode
   watch). A rename of the file *away* re-paths the document (existing `Renamed` semantics) and leaves the watch on the old directory.
3. **W53-06:** `Renamed(root -> x)` cannot come from the real watcher (the root's parent is not watched); the arm is guarded anyway
   (injected in the unit test). With the real watcher a root rename surfaces as the replay/vanished branch: docs `DeletedOnDisk`,
   `RescanNeeded`, paths kept inside the root.
4. **W53-08:** `null` → `E_LSP` follows the brief's owner decision; the VS Code semantics the reviewer cited remain assumed, not
   verified against the spec text. A server that advertises `prepareProvider` and answers `null` for a renameable position now gets no
   rename request (it would have failed late with `Parse` before).
5. **Residual (W53-01):** `mark_saved_current` checks `revision() == rev` and then calls `note_saved(rev)`; the two calls are not one
   atomic step on the owner side. The contract that makes this safe is the one the conformance suite already checks — `is_dirty()` is
   `revision() != saved_revision()` — so a source implementing `note_saved` as "clear the dirty flag" regardless of `rev` would need
   the proto-side `with_snapshot`/CAS the brief allowed; none exists today.
6. `research/probes/w53-review-app/README.md` now ends with the W54 expectation changes; the committed logs are the quoted runs.
