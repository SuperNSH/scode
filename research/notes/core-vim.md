# WS5a — `crates/scode-vim`: C1 pure-Rust Vim keymap (id `vim`)

| | |
|---|---|
| Status | done (builds, 161 tests green; fix 2026-12-23: `VimKeymap::document_changed`, see §7) |
| Owner | WS5a vim agent (orchestrator `t1d7`, pi `zai/glm-5.4`) |
| Last updated | 2026-12-23 |
| Depends on | `docs/ARCHITECTURE-EXTENSIONS.md` §1/§2 C1/§9 row 58, `docs/adr/0013-shared-editor-document.md`, `research/notes/ext-survey/nsvim.md` R2/R3/R6, `/home/thragg/cache/scode-brief-vim.md` |

Branch `core/vim` in `../scode-wt-vim`, cut from `master` `84ea18e`. Nothing outside `crates/scode-vim`, root `Cargo.toml`/`Cargo.lock`, `THIRD_PARTY_NOTICES.md`, one accessor in `crates/scode-syntax`, and this note was touched. No UI files, no `docs/`, no `specs/`, no `references/`.

## 1. What landed

| Path | What |
|---|---|
| `Cargo.toml`, `Cargo.lock` | `crates/scode-vim` added to `members` and `[workspace.dependencies]` (`scode-vim = { path = "crates/scode-vim" }`). Nothing depends on it: 0 B when unused. |
| `crates/scode-vim/Cargo.toml` | deps `scode-proto`, `scode-syntax`, `tree-sitter` (workspace pin, for the `Node` type the object walker reads), `serde`; optional `scode-doc` behind the default feature `shadow-doc`. Dev: `serde_json`, `proptest`, `divan`, `scode-languages`. |
| `src/key.rs` | `KeyInput`, `KeyCode`, `parse_key`, `parse_keys` (`"\u{1b}"`, `<C-w>`, `<cr>`). |
| `src/doc.rs` | `trait VimDoc` (byte offsets: `len_bytes`, `line_count`, `line_start`, `line_slice`, `slice_bytes`, `char_at`, `char_before`, `first_non_blank`, `eol_kind`, `edit(Vec<ByteChange>)` = one undo unit) and `impl VimDoc for scode_doc::ShadowDoc` (feature `shadow-doc`). |
| `src/state.rs` | `Pos`, `VisualKind`, `Visual`, `VimMode`, `VimAction` (serde DTOs, `String` paths), `Reg`/`Registers`, `Options`, `CmdLine`, `Search`, `VimSymbol`, `VimKeymap` (`new`, `mode`, `cursor`, `visual`, `pending`, `registers`, `last_search`, `last_message`, `heap_bytes`, …). |
| `src/buf.rs` | `Buf` (read view over `VimDoc` with a one-line cache, chunked whole-document char scan for `%`/`i(`), `Ctx` (per-key edit buffer, `flush` → one `EditBatch`, marks shifted on flush). |
| `src/engine.rs` | `handle_key`, `handle_key_with(doc, syntax, key)`, `handle_str`, `insert_text`, `paste_text`, `clipboard_arrived`, `remember_jump`, `jump_list`, `move_lines`, `word_range_at`, `search_matches`, `symbols`, `scroll_by`; `settle`, registers, marks, jump list, put. Messages and errors also come back as `VimAction::Message`. |
| `src/motion.rs`, `regex.rs`, `search.rs`, `sentence.rs`, `tags.rs`, `textobj.rs` | motions (all of the brief's list + `whichwrap`), the Vim-magic regex (literal fast path, `nomagic`), `/ ? n N * # gn gN`, sentences, `it/at`, `iw aw iW aW is as ip ap` and bracket/quote objects. |
| `src/operator.rs`, `cmds.rs` | operators (`d c y > < = gu gU g~ g? gc J p P "x`), `comment_token`, `:m`/`:t` line moves, macros `q @`, Ctrl-a/x, scrolling, jumps, `gf`, `U`, `gn`. |
| `src/visual.rs`, `insert.rs`, `replace.rs`, `system.rs` | Visual char/line/block (block insert, visual put, `gv`, visual dot repeat), Insert (auto-indent, autoclose, Ctrl-w/u/t/d, arrows, Home/End, Ctrl-Backspace/Delete/←/→ word keys), Replace `R` with Backspace restore. |
| `src/cmdline.rs`, `ex.rs`, `confirm.rs`, `options.rs` | `: / ?` line with history, Ex ranges (`%`, `.,+n`, `'a,'b`, `'<,'>`, `;`, `/pat/`), `:s` with `[g c n e i I count]` and `:s///c`, `:g :v :d :y :pu :m :t :k :j :sort :norm :marks :delm :noh :set :u :red`, `:w :wa :wq :q :qa :wqa :x :e` as actions, `:!`/range filters, app commands as `VimAction::Ex{cmd}`. |
| `src/objects.rs`, `src/langs.rs` | tree-sitter objects `af if ac ic aa ia a/ i/` and `]f [f ]c [c ]a [a`, symbol list, per-language node tables (ported) over `scode_syntax::Document::visit_tree`. |
| `src/lib.rs` | public API incl. `run_ex`, `SyntaxObj`, `object_range`, `object_jump`. |
| `crates/scode-syntax/src/document.rs` | the one allowed edit: `Document::visit_tree(|root| …)` (read-only root visitor, no snapshot/cache/parse) + test `visit_tree_reads_the_incremental_tree_without_a_snapshot`. |
| `tests/common/mod.rs` | `TestDoc` (String-backed `VimDoc` with an undo stack) and `feed` (answers Undo/Redo/ClipboardRead/ClipboardWrite like the app). |
| `tests/vim_normal.rs` (74), `vim_visual.rs` (15), `vim_ex.rs` (25), `vim_more.rs` (16), `vim_syntax.rs` (14), `vim_doc_conformance.rs` (2), `vim_properties.rs` (3 proptests, 600 cases each), `vim_zero_idle.rs` (3), `vim_budget.rs` (1 + 1 ignored p50/p95 printer), `vim_smoke.rs` (1), `src/regex.rs` unit tests (6). | 160 tests. |
| `benches/vim_bench.rs` | divan: `key_1000dw_10k_lines`, `search_needle_10k_lines`, `substitute_all_10k_lines`, `dot_repeat_100x_1k_lines`, `insert_typing_1000_chars_10k_lines`. |
| `THIRD_PARTY_NOTICES.md` | three nsvim rows (keymap, regex, tree-sitter objects): code, MIT headers preserved (`SPDX-License-Identifier: MIT` + "Ported from nsvim" per file), source paths. |

Design facts worth knowing:
- **One `edit()` call = one undo unit.** A command buffers its edits in pre-edit byte coordinates (`Ctx::edits`), `flush` sorts them, converts to sequential `ByteChange`s (same-start insertions after a deletion land at the deletion point) and sends one `EditBatch`. Positions computed after an edit are raw; `settle` clamps once the edit has landed.
- **Undo is the Editor's**: `u`/`Ctrl-r` emit `VimAction::Undo`/`Redo`. An insert session is therefore N units (one per key) unless the bridge coalesces — a deviation from nsvim (session = one step). Macros, `:normal` and the dot-repeat replay flush per key for the same reason (positions must read the live text).
- **No clipboard round trip on a keystroke**: `p` puts the unnamed register synchronously; only explicit `"*`/`"+` reads emit `ClipboardRead` and the app answers with `clipboard_arrived`. Every unnamed store emits `ClipboardWrite{register:'"'}` for the app to mirror.
- **Zero threads / timers / statics / env / fs**: `tests/vim_zero_idle.rs` reads `/proc/self/task` before/after 10 000 keys (new task ids: none), asserts `size_of::<VimKeymap>() + heap_bytes()` < 64 KiB fresh and after 100 keys, and scans the crate source for `available_parallelism`, `thread::`, `static` (non-`&'static`), `std::env`, `fs::`, `Instant::now`, `unsafe {`, … (zero hits). `#![forbid(unsafe_code)]`, `#![deny(missing_docs)]`.
- `scode-syntax` `visit_tree` was needed because `syntax_nodes()` is a flat pre-order snapshot with no parent/sibling/field links; a visitor on the root node is the smallest read-only accessor (no `Vec<TreeNode>` allocation per `af`).

## 2. Ported tests (nsvim `#[test]` → scode-vim)

| nsvim file | `#[test]` | ported | deferred (reason) |
|---|---|---|---|
| `vim/tests.rs` | 40 | 38 (in `vim_normal.rs`) | `leader_and_app_keys…` leader half (Space leader menu is UI; Space = `l`), `empty_buffer…` no-document half (keymap is always bound to a document); `ctrl_w_moves…` adapted to `Ex{"<C-w>l"}` |
| `vim/more_tests.rs` | 20 | 16 | `uppercase_marks_open_their_file`, `ctrl_o_returns_to_another_file` (single-document keymap; file marks are per keymap), `vim_keys_drop_extra_cursors` (classic keymap), `rename_and_code_action` adapted to `Ex` |
| `vim/visual_tests.rs` | 10 | 10 (`vim_visual.rs`) | — |
| `vim/ex_tests.rs` | 17 | 15 (`vim_ex.rs`) | `ex_commands_that_ask_the_app` folded into pass-through test; `file_commands_return_actions` adapted (paths verbatim, no E471 validation in the core) |
| `vim/system_tests.rs` | 10 | 1 (`insert_editing_keys…`, non-macOS word keys) | 9: macOS `⌘` shortcuts, Alt-arrow line moves (`classic::line_edit`), `cmd_z/c/x/v/a/enter` — UI/app chords |
| `vim/audit_tests.rs` | 10 | 8 (spread over `vim_normal.rs`/`vim_ex.rs`) | `e_without_bang_keeps_unsaved_changes` (keymap has no dirty flag), `b_takes_a_buffer_number…` (buffer list is the app's) |
| `vim/regex.rs` | 5 | 5 (in-module) + 1 new | — |
| `syntax/tests.rs` | 24 | 12 (`vim_syntax.rs`: Rust ×5, Python, TS, TSX, Go, JSON, odd input, incremental edit, symbols) | 12 for grammars scode-syntax does not ship (JS, C, C++, Java, Ruby, Bash, Lua, Markdown fences) — the tables are ported, the tests need the grammars |
| new (not in nsvim) | — | 44: conformance ×2, properties ×3, zero-idle ×3, budget ×2, smoke, `vim_more.rs` ×16, extra normal/visual/ex rows | — |

Total `cargo test -p scode-vim`: **160 passed / 0 failed / 1 ignored** (`per_key_p50_p95_at_10k_lines`, prints rows). `cargo test -p scode-syntax`: 21 passed / 0 failed (20 existing + 1 new).

## 3. Commands run (last green state)

| Command | Result |
|---|---|
| `cargo test -p scode-vim -p scode-syntax` | 181 passed / 0 failed / 1 ignored (before the §7 fix; after it `cargo test -p scode-vim` alone: 161 passed / 0 failed / 1 ignored) |
| `cargo clippy -p scode-vim -p scode-syntax --all-targets -- -D warnings` | clean (only the workspace "unused dependency scode-vim" note, which is the opt-in default-off design) |
| `cargo fmt --all -- --check` | clean |
| `cargo bench -p scode-vim` | ran once (bench profile, ShadowDoc): `key_1000dw_10k_lines` median 6.9 ms (1000 keys ≈ 6.9 µs/key), `search_needle_10k_lines` 5.2 ms, `substitute_all_10k_lines` 211 ms, `dot_repeat_100x_1k_lines` 1.46 ms (100 keys ≈ 15 µs/key), `insert_typing_1000_chars_10k_lines` 3.9 ms |
| `cargo test --profile bench -p scode-vim --test vim_budget -- --ignored --nocapture` | ran once (before the last regex/ex micro-optimisations): see §4 |
| `cargo check --workspace` | **not run** (orchestrator stopped further builds) — assumed green: `-p scode-vim -p scode-syntax` check/clippy are clean and no other crate changed. |

Every build/test ran after `bash ~/cache/scode-build-guard.sh` with `CARGO_BUILD_JOBS=2`, `CARGO_TARGET_DIR=$HOME/cache/vim-target`, `TMPDIR=$HOME/cache/tmp`, `CARGO_PROFILE_DEV_DEBUG=0`.

## 4. Budget (measured, 200 samples, `scode_doc::ShadowDoc`, bench profile = release + LTO; p50 / p95)

| Row | p50 | p95 | Budget | Verdict |
|---|---|---|---|---|
| key `dw` at 10k lines (1000 dw, per key) | 7 µs | 9 µs | ≤ 1 ms p95 | met |
| key `x` at 10k lines | 6 µs | 12 µs | ≤ 1 ms | met |
| key `j` at 10k lines | 1 µs | 2 µs | ≤ 1 ms | met |
| typing `x` in Insert at 10k lines | 5 µs | 7 µs | ≤ 1 ms | met |
| `dd` at 10k lines | 7 µs | 12 µs | ≤ 1 ms | met |
| search `/needle` (absent) at 10k lines | 4 829 µs | 6 778 µs | ≤ 1 ms p95 | **missed** — floor is the trait: 10 000 `ShadowDoc::line_text` fetches alone cost 4.1 ms (measured: `10k line_text fetches: 4.122 ms`). The keymap adds ≈0.7 ms. |
| `:g/line 9999/d` at 10k lines | 4 561 µs | 5 322 µs | ≤ 1 ms | **missed**, same scan floor |
| `:%s/words/terms/g` at 10k lines (10 000 matches) | 206 760 µs | 231 414 µs | ≤ 20 ms | **missed** — 193 ms of it is `ShadowDoc::edit` with 10 000 changes (measured directly on `DocumentSink::edit`: `ShadowDoc::edit with 10k changes: 192.9 ms`; its snapshot-segment bookkeeping is quadratic in changes). The keymap's own part is ≈14 ms (≈5.5 ms scan + ≈8 ms match/replace building). |
| `:%s/zzz/terms/g` (no match) at 10k lines | 5 483 µs | 6 848 µs | ≤ 20 ms | met |

nsvim's quoted 0.15–0.6 ms/key at 200k lines and 182 ms for `:%s` at 200k lines are **assumed** (not reproduced here; different document engine). Numbers after the last micro-optimisations (`may_start` one-pass byte table, memchr-style literal scan, `:s` without per-segment allocations) are **not measured** — the re-run was stopped; expected effect is small relative to the two floors above. `TestDoc` rows from the same run are omitted: its `line_start`/`edit` are O(n) and say nothing about the real binding.

## 5. Mutation self-check (each: break → ported test fails → `git checkout`)

| Behaviour | Mutation | Test | Result |
|---|---|---|---|
| dot repeat | `repeat_dot`: replay of the insert keys disabled (`if false && …`) | `vim_normal::dot_repeats_a_change_with_its_text` | FAILED (`"xxxx  baz"` vs `"xx xx baz"`) ✓ |
| `daw` on the last word of a line | `textobj::word`: `aw` no longer takes the blank after the word | `vim_more::word_objects_with_counts_and_whitespace_rules` | FAILED (`"two three"` vs `"three"`) ✓ |
| `:%s` with `g` | `ex::substitute`: `let global = false` | `vim_ex::substitute_with_g_and_ranges` | FAILED ✓ |
| visual-line `>` | `operator::apply`: indent passes `right = false` | `vim_visual::visual_case_shift_and_join` | FAILED ✓ |
| block-visual `d` | `operator::delete_block`: no edit pushed | `vim_visual::block_delete_and_change` | FAILED ✓ |

(Note: mutating `fwd_word`'s `eol` stop or `motion_range`'s line-start rule alone does *not* flip `dw_on_the_last_word_of_a_line_does_not_join` — the two rules cover each other on that input; hence the `aw` mutation was used for that row.) All mutations reverted; `git status` clean apart from the intended files.

## 6. Residuals / deviations to decide on

1. **Undo granularity**: one `edit()` = one unit, so an insert session, a macro, `:normal` and a counted `o` are N units (nsvim: one). The bridge may coalesce consecutive `EditBatch`es of one session if the Editor's undo supports grouping; the keymap cannot without buffering text the user must see.
2. **Budget floors are in `scode-doc`/the trait, not the keymap**: (a) `VimDoc::line_slice -> String` forces one allocation per line (search / `:g` / `:s` scans ≈ 0.4 µs/line); a `line_str` returning `Cow<'_, str>`/a GAT borrow would remove most of the 4 ms; (b) `ShadowDoc::edit` with 10 k changes costs 193 ms (segments `split_segments_at` per change) — the `:%s` 20 ms budget needs a linear path there or a coarser batch. Both are outside this workstream's allowed edits.
3. `:e` without `!` cannot check dirty state (no `is_dirty` on `VimDoc`); `ZZ`/`:x` always emit `Save`.
4. Paths are passed verbatim (`~`, relative); `gf` emits `GotoFile(Pos)` and the app resolves the name (the keymap never touches the file system, unlike nsvim's `exists()`).
5. Marks live in the keymap as byte offsets and move only with the keymap's own edits; an external edit (undo by the Editor, another collaborator) does not move them.
6. Uppercase (file) marks, `Ctrl-o` across files and `:b N|name` are single-document here; they need the app's buffer list.
7. `whichwrap` default is `"b,s"` (Vim's default); `wrap`, `number`, etc. pass through as `SetOption` to the app.
8. `crates/scode-syntax` gained `visit_tree` (one method + one test); the C/JS/Java/Ruby/Bash/Lua object tests wait for grammars.
9. `cargo check --workspace` was not run before the stop; run it before merging.

## 7. Fix (2026-12-23): the host had no way to report an undo

**Defect** (found by `vim_properties::random_keys_never_panic_and_keep_the_cursor_in_the_text` on a fresh seed during the orchestrator's verification): `cursor Pos { line: 0, col: 6 } after "u" in "  r\n"`. `settle` is `pub(crate)` and ran only inside `handle_key`; the host applies `Undo`/`Redo` (and any external `EditBatch`) outside the keymap, so the cursor was never clamped to the shrunken text.

**Fix**: public, documented `VimKeymap::document_changed(&mut self, doc: &dyn VimDoc)` (`src/engine.rs`): clamps the cursor and the Visual anchor for the current mode and keeps the view on the cursor, exactly what `settle` does after a key; pending keys, registers and marks are untouched. The crate doc (`src/lib.rs`) now states the contract: the bridge calls it after applying an `Undo`/`Redo` action and for every external `EditBatch` (ADR-0013 `subscribe`). The test harness `tests/common/mod.rs::feed` calls it after every `Undo`/`Redo`. Regression test `vim_normal::undo_that_shrinks_the_line_keeps_the_cursor_on_the_text`: `"  r\n"`, `Axyz<esc>uuu` → text `"  r\n"`, cursor `(0, 2)`; redo keeps the cursor where the undo left it (the Editor may move it itself); plus an external `ByteChange` applied to the `TestDoc` with the keymap only told through `document_changed`. The proptest keeps proptest's default file failure persistence (`tests/vim_properties.proptest-regressions` on failure). Verified with one `cargo test -p scode-vim` run (161 passed / 0 failed / 1 ignored) and `cargo fmt --all -- --check`; no bench or re-measurement, per the orchestrator.

**Defect (vim-fix3, 2026-12-23):** the property tests panicked in `TestDoc::edit` (`change 0..1 outside 0 ("")`) on `ed(" ")` + `s <del> h <esc> d z.`; it is now the deterministic `dot_repeat_after_a_deleted_char_on_an_emptied_line_emits_no_invalid_change` in `crates/scode-vim/tests/vim_regressions.rs`. Root cause: `.` replay (`normal::repeat_dot`) ran `exec` of the recorded operator (`s`), which queued its `0..1 → ""` edit in `Ctx::edits`, then replayed the recorded insert keys against the document *before that edit landed*, unlike a live session where every key ends in `ctx.settle` (`engine.rs`). `<del>` read the stale `h`, queued `0..1` a second time, and `flush` emitted both; the second was invalid against the text after the first. Fix: `repeat_dot` flushes the operator's edit before replaying the keys (one unit, as in the live session). `flush` now also validates at emission time: it drops any change whose start or end is off a char boundary (new defaulted `VimDoc::is_char_boundary`, overridden by `ShadowDoc` and the test doc) or whose shifted range exceeds the running text length as the preceding changes apply.

Persistence: the reproducer is not in `tests/vim_properties.proptest-regressions` because `vim_properties.rs` uses the proptest default `failure_persistence` (the `proptest-regressions/` directory), so that file is not read. Post-fix: `cargo test -p scode-vim` 164 passed / 0 failed (1 ignored), the `vim_properties` binary 25/25 on fresh seeds, clippy `-D warnings` and `fmt --check` clean.
