# core-git — `services/scode-git`: C3 git panel service on gix (minimal) + the `git` CLI (WS4c, `id=git`)

| | |
|---|---|
| Status | done (residuals below; three deviations from the brief's letter, all deliberate) |
| Owner | subagent `git` (pi `zai/glm-5.4`, terminal `t1d7` orchestrator) |
| Last updated | 2026-12-23 |
| Depends on | `docs/ARCHITECTURE-EXTENSIONS.md` §1 (invariants 1–2, 5), §2 C3 (1 process per open panel), §3, §5.2, §6.2 (`notify` + 300 ms debounce), §8, §9 #71; `/home/thragg/cache/scode-brief-git.md`; `research/notes/core-service.md` (host crate: `child::run_concurrent`); `research/notes/ext-survey/{gitublo,comonad}.md` |
| Branch / worktree | `core/git` @ `/home/thragg/nsh/scode-wt-git` (cut from `master` `7535083`) |

Verified = read/run on this box; assumed = not measured. All numbers come from the commands in
§Commands with `TMPDIR=$HOME/cache/tmp`, `CARGO_TARGET_DIR=$HOME/cache/git-target`, `CARGO_BUILD_JOBS=2`,
`CARGO_PROFILE_DEV_DEBUG=0`, `bash ~/cache/scode-build-guard.sh` before every cargo invocation, never
`/tmp`. `gix` 0.91.0 was not in the registry cache and was fetched once (network index reachable);
the dependency tree was built once per profile (dev, release), later builds recompiled only `scode-git`.

## What landed (exact paths)

| Path | Content |
|---|---|
| `services/scode-git/Cargo.toml`, `Cargo.lock`, `.gitignore` | **separate workspace** (`members = ["."]`, `rust-version = "1.97"`, `license = "Apache-2.0"`); deps: `scode-service` (path, `default-features = false, features = ["host"]`, **no `sandbox`**), `scode-proto`, `serde`, `serde_json`, `parking_lot 0.13`, `gix = "=0.91.0"` (`default-features = false, features = ["revision", "sha1", "parallel"]`), `notify = "=9.0.0"`, `rustix = "=1.1.6"` (`event`); dev `divan`, `tempfile`. `[profile.release] opt-level = 3, lto = "thin"`; `[lints.rust] unsafe_code = "forbid", missing_docs = "deny"`. Root `Cargo.lock` untouched (`git status` shows only `services/scode-git/`) |
| `src/lib.rs` | `#![forbid(unsafe_code)] #![deny(missing_docs)]`; modules below; no tokio, no network |
| `src/parse.rs` | pure parsers: `parse_status` (porcelain v2 `-z --branch`: `1`/`2`/`u`/`?`/`!`, `# branch.oid/head/upstream/ab/stash`), `parse_name_status` (`-M`, `R100`/`C75` scores), `parse_numstat` (`-` binary, rename shape), `parse_log` (7 NUL fields/commit), `parse_branches` (`for-each-ref`), `parse_remotes` (`remote -v`), `parse_version`, `fields`, `cut_utf8` |
| `src/model.rs` | wire DTOs: `FileStatus`, `Change`, `BranchHeader`, `StatusParse`, `LineStat`, `DiffFile`, `Commit`, `Branch`, `Remote` |
| `src/git.rs` | `Git`: the bounded read-only runner — `env_clear()` + `PATH`, `HOME`, `GIT_CONFIG_NOSYSTEM=1`, `GIT_TERMINAL_PROMPT=0`, `GIT_OPTIONAL_LOCKS=0`, `LC_ALL=C`; `-C root --no-optional-locks -c core.fsmonitor=false -c core.quotePath=false -c color.ui=false -c gc.auto=0 -c maintenance.auto=false`; **10 s wall deadline** and **64 MiB output cap** enforced with `poll(2)` over both pipes (no reader thread), `kill` + `wait` on a breach; an `Arc<AtomicU32>` invocation counter (`runs()`) |
| `src/repo.rs` | gix `open` → fallback `discover` (sub-directory, bare): `OpenInfo { root, workdir, commonDir, gitDir, head: { oid, symbolicRef }, branch, upstream, detached, bare, shallow, gitVersion, trusted }`; one `gix::Repository` per open panel with the 4 MiB object cache; `staged_base()` (HEAD or the empty tree) |
| `src/status.rs`, `src/log.rs`, `src/diff.rs` | `git status --porcelain=v2 -z --branch --untracked-files=all`; `git log --skip <cursor> -n <limit+1> --format=%H%x00%P%x00%an%x00%ae%x00%at%x00%s%x00%D%x00`; `git diff -M --no-ext-diff --no-textconv [--cached] --name-status -z` joined with `--numstat -z`; `diff_text` = the `BigFile` guard (`plan(size)`: > 16 MiB → `binary: true`, **no `git` run, no read**) then `git diff --no-color --no-ext-diff --no-textconv [-- cached] -- path`, cut at the last newline ≤ `maxBytes` |
| `src/watch.rs` | `Watcher`: one `notify::recommended_watcher` on the git dir (recursive) + the work-tree root (non-recursive); `classify()` (gitublo skip rules: `.git/objects`, `.git/lfs`, `fsmonitor--daemon*`; `Access` events dropped — inotify reports the watcher's own directory walk as `Access(Open)`); **300 ms debounce + 2 s max wait settled by the `watch` request itself on the worker thread** (no debounce thread, no timer while idle); events `{ kind, seq, at_ms }` buffered ≤ 256 with `truncated`; `interrupter(flag)` for `cancel` |
| `src/service.rs` | `GitService` (`Dispatch`): op routing, params (`E_PARSE`), header-budget paging (`HEADER_BUDGET = 60 KiB`, `take_page`/`fit`), `BoundedMemo` (≤ 64 entries, FIFO, struct field), the `grep` test for process-wide caches |
| `src/main.rs` | `child::run_concurrent(GitService::new())` — **no self-sandbox** (below) |
| `tests/common/mod.rs` | fixtures through the `git` CLI (`git_env`, `init`, `commit_all`, `repo()` with `services/` + `home/` beside the repository so `reset --hard` never touches them), supervisor spawn with the root **directory fd** as document (fd 0) and `{PATH, HOME, GIT_CONFIG_GLOBAL=/dev/null, …}` as env, `/proc` readers (threads, PSS, ticks, voluntary switches, children) |
| `tests/parse.rs` (21), `tests/service_suite.rs` (13), `tests/watch.rs` (6), `tests/lifecycle.rs` (4 + 1 ignored), lib unit tests (12) | below |
| `benches/git_bench.rs` | divan `parse_status_2k_changes_100k_paths`, `parse_log_1k`, `status_end_to_end_10k_files` |
| `THIRD_PARTY_NOTICES.md` | 5 new rows (gitublo code, comonad code, gix, notify, rustix/parking_lot/…); the two refused static caches named there |

### Op table

| op | params | result |
|---|---|---|
| `open` | `{ root, trusted? }` | `OpenInfo` |
| `status` (`{"custom":"status"}`) | `{ cursor?: 0, limit?: 500 (≤ 5 000) }` | `{ branch, oid, upstream, ahead, behind, stash, staged[], unstaged[], untracked[], conflicted[], counts { staged, unstaged, untracked, conflicted }, total, len, next }` |
| `log` | `{ limit?: 100 (≤ 1 000, clamped), cursor?: 0 }` | `{ commits: [{ oid, parents, author, email, time, subject, subjectTruncated?, refs }], len, next }` |
| `diff` | `{ path?, staged?, cursor?: 0, limit?: 500 }` | `{ files: [{ path, status, from?, additions?, deletions?, binary, similarity? }], total, len, next }` |
| `diff_text` | `{ path, staged?, maxBytes?: 256 KiB (≤ 1 MiB, else E_PARSE) }` | `{ path, staged, binary, truncated, len, sizeBytes }`, patch in the frame payload (`pixels` absent → the codec's pixel contract does not apply; verified `Channel::send` + `Supervisor::request` carry it) |
| `branches` / `remotes` | `{}` | `{ branches: [{ name, oid, upstream?, isHead, worktree? }], total }` / `{ remotes: [{ name, fetch?, push? }], total }` |
| `watch` | `{ cursor?: 0, maxWaitMs?: 25 000 (clamped) }` | `{ events: [{ kind: head\|index\|refs\|workdir\|config, seq, at_ms }], cursor, truncated }` |
| `status` (probe) / `close` | `{}` | `{ open, root?, gitVersion?, gitRuns, watch { buffered, seq }, memo, threads }` / `{}` |

`why:` paging — the 64 KiB header cap of `scode-ipc/v1` (verified: a 10 × 70 KiB-subject page was
rejected by the child loop as `header_len 70260 exceeds 65536` before the fix), so every list stops at
`limit` **or** 60 KiB of JSON and `next` carries the cursor of the rest; a commit subject is cut at
1024 bytes (`subjectTruncated`), decorations at 64 entries, so one commit always fits.

## Design facts worth knowing

- **Document = the repository root path** (a panel service, not a viewer): the supervisor hands the
  root **directory** over on fd 0 (`O_RDONLY | O_DIRECTORY`, its `fstat` is the quarantine key) and the
  path in `open { root }`; the service never reads fd 0. `launch.env` must carry `PATH` (for `git`) and
  `HOME`; the supervisor's `env_clear()` is kept, the runner clears again and adds only its fixed keys.
- **gix `parallel` feature** (deviation 1): upstream gitublo uses `features = ["revision", "sha1"]` and
  opens the repository inside every call (on a fresh thread) because `gix::Repository` is `!Send`
  without `parallel` (`Rc<gix_odb::Store>`, `Rc<config::File>` … — measured: `error[E0277]` on
  `impl Dispatch`). Here the repository lives on the one worker thread of `run_concurrent`, so
  `parallel` was added: it only switches gix's `Rc`s to `Arc`s (`gix-features/threading.rs:13`); no
  network, no tokio. `notify-debouncer-full` was **not** needed (deviation 2): the 300 ms debounce is
  settled by the `watch` request itself, so the idle thread count stays 3 (main + worker + notify's
  inotify thread) with **no debounce thread and no timer**.
- **Long-poll `watch`** (one worker): the request blocks on a `parking_lot::Condvar::wait_for` to the
  earlier of `last_raw + 300 ms`, `first_raw + 2 s` and the request deadline; raw events from the
  notify thread set a pending-kind set and `notify_all`. A burst becomes one event per kind. `cancel`
  (`Op::Cancel { gen }`, answered by the main thread) fires `interrupter(flag)` → `E_CANCELLED`; the
  host then `bump_gen()`s as §5.2 prescribes. Consequence (residual): while a `watch` is pending,
  `status`/`log`/`diff` wait for it; the host polls `watch` → `status` sequentially, or `cancel`s.
- **0 polling loops**: nothing is scheduled while idle. Measured below: 5 s and 60 s windows with
  0 CPU ticks and 0 voluntary context switches at 3 threads.
- **0 unbounded caches**: `grep -rnE "static .*Mutex|OnceLock|LazyLock|lazy_static" src/` is empty
  (exit 1; run before the commit and by the unit test `service::tests::no_process_wide_caches_in_src`,
  which builds the pattern from pieces so its own source does not match). The only memo is
  `BoundedMemo<(HEAD oid, cursor, limit), Vec<Commit>>`, cap 64, FIFO, a field of `Opened`, dropped on
  `close` (`status.memo` = 3 after three log pages; `0` after `close`). gix's object cache is the
  upstream 4 MiB per open repository, not per call.
- **`BigFile`**: `plan(size)` refuses files > 16 MiB before any process is spawned: for a 20 MiB
  staged file `diff_text` answers `binary: true, len: 0, sizeBytes: 20971520` with `gitRuns` unchanged
  (verified through the probe op), and `diff` reports `binary: true` with no counts from numstat's `-`.
- **Bounded runner**: output > 64 MiB → `git` killed, `E_UNSUPPORTED` with `detail "output > 67108864
  bytes; git killed"`; the stderr tail (4 KiB) is the `E_IO` detail of a non-zero exit; spawn failure
  (`git` missing from `PATH`) is `E_IO "git --version: No such file or directory (os error 2)"`.

## The no-sandbox decision (recorded)

`scode-git` is **not** self-sandboxed (`launch.sandbox = false`, no `LinuxSandbox::apply` in `main`):
it must `exec` `git` on a repository path, and the §6.3 viewer sandbox is inherited across `exec`
(seccomp denies `execve`; Landlock has no readable path), so it cannot apply — the same decision as
`scode-acp` (the brief's recorded decision). Containment instead: the supervisor's own process group
+ per-request deadline (`deadline:30000` → `killpg`) + sticky quarantine; the read-only `git`
discipline (`--no-optional-locks`, `GIT_OPTIONAL_LOCKS=0`, no fsmonitor, no hooks are ever run by the
ops used, no prompts, no system config); the 10 s / 64 MiB runner bounds; `#![forbid(unsafe_code)]`
intact. `why:` written in the module docs of `src/git.rs` and `src/main.rs`.

## Adaptation list

| Upstream | Taken | Changed / refused |
|---|---|---|
| gitublo `core/src/git.rs` (85 L) | the whole command discipline | added `env_clear()` + minimal env, `GIT_CONFIG_NOSYSTEM=1`, deadline, output cap, `poll` on both pipes, invocation counter |
| gitublo `core/src/status.rs` | `parse_status` header parsing, record split, `is_binary` idea, the two unit tests (ported in `src/status.rs`) | untracked line counting (reads files) and `count_text_lines` not taken; classification into staged/unstaged/untracked/conflicted by `X`/`Y` letter added |
| comonad `git_parse.rs` (496 L) | `fields`, `parse_status`/`parse_name_status`/`parse_numstat` shapes, the 100 k budget test (as `parses_a_large_numstat_in_time`, 500 ms debug / 100 ms release) | `static COUNTS` cache + `count_lines` **refused** (reads every untracked file); `in_folder`, `parse_ls_files`, `in_vault_config` (Obsidian) not taken; `recreated()` (deleted-then-untracked = modified) not taken — the panel shows both the staged deletion and the untracked path (`staged_deletion_back_as_untracked_is_both`) |
| gitublo `core/src/watch.rs` (482 L) | `DEBOUNCE = 300 ms`, `MAX_WAIT = 2 s`, `skip` rules (ported as `classify`, test `ignore_rules`), Linux non-recursive work-tree watch | the per-folder inotify walk (hundreds of watches), the `git check-ignore` spawn on new build folders, the debounce **thread** (`gitublo-watch`) — replaced by the request-settled debounce; the project-id map and `set_targets` not needed for one repo |
| gitublo `core/src/gitx.rs` (335 L) | `open` with `object_cache_size_if_unset(4 MiB)`, unborn-HEAD handling, the upstream lookup | the log walk, tags, describe, merge-base, unpushed, worktrees **not** taken (the CLI is the one source for `log`/`branches`/`remotes`, per the brief); one open per panel instead of per call |
| gitublo `core/src/diff.rs` (424 L) | `join_files` idea (name-status `-M` + numstat with renames → one list) | `split_patch`, `quote_path`, `untracked_patch`, character-level diff not taken |
| gitublo `core/src/bigfile.rs` (269 L) | the size guard (`plan`) and `is_binary` (NUL in the first 8000 bytes) idea | the strided line index, `lines()` (log-viewer use case) not taken |
| gitublo `core/src/commits.rs:148` `repo_names`, `core/src/project.rs:247` `squash_merged_cached` | nothing | **both `static OnceLock<Mutex<HashMap>>` caches refused** (process-wide, never evicted — Decision 71 "all caches that outlive their feature"); replaced by `BoundedMemo` (cap 64, field, dropped on `close`) for the one thing worth memoizing here (log pages keyed by HEAD), and by not porting the 2 000-commit name unification or squash-merge detection |
| gitublo `discover.rs`, `recent.rs`, `remote.rs`, `picture.rs`, `avatar.rs`, `forge.rs`, `http.rs`, `token.rs` | nothing | machine-wide repository discovery, stash-line counting, remote-URL parsing, image diffs, forge/MR data, `ureq`/`rustls`/`keyring`/`image` — out of a panel service and forbidden deps |
| gitublo `core/tests/{repos,bigfile_memory}.rs` (14 tests) | ideas: "`.git` untouched" (checked indirectly: every fixture is read-only after `open`; `git status` runs with `--no-optional-locks`) | counting-allocator peak test belongs to `scode-bench` (not done here) |

## Commands and counts

| Command (in `services/scode-git`) | Result |
|---|---|
| `cargo test --workspace --no-fail-fast` | **56 passed / 0 failed / 1 ignored** — lib 12, `parse` 21, `service_suite` 13, `watch` 6, `lifecycle` 4 (+1 ignored) |
| `cargo test --test lifecycle -- --include-ignored` | 5 passed / 0 failed (the 60 s idle variant included; 68.5 s) |
| `cargo clippy --workspace --all-targets -- -D warnings` | clean |
| `cargo fmt --all -- --check` | clean |
| `cargo bench` (release, thin LTO) | see §Bench |
| root: `cargo check --workspace` (once, same target dir) | ok (5.7 s; root `Cargo.lock` unchanged) |
| `grep -rnE "static .*Mutex\|OnceLock\|LazyLock\|lazy_static" src/` | empty (exit 1) |
| `git status --short` at the repo root | only `?? services/scode-git/` (and the two doc files) — no root crate, `docs/`, `specs/`, `references/`, UI file touched |

### Tests (what each proves)

| Suite | Tests |
|---|---|
| `parse.rs` (21) | `porcelain_v2` (gitublo), `every_index_and_worktree_letter` (`M .M A D T AM AD MM`, type-2 `R`/`C` on each side with `from`), `rename_in_both_sides_is_staged_and_unstaged`, `unmerged_and_ignored_records` (`u UU/AA/DU`, `!`), `headers_detached_initial_no_upstream_stash`, `staged_deletion_back_as_untracked_is_both`, `comonad_status_relative_to_folder_becomes_repo_relative`, `malformed_records_are_skipped_not_panics`, `fields_helper`, `name_status_with_scores_renames_copies`, `name_status_line_fed_output_and_hostile_tail`, `numstat_renames_and_binaries` (comonad fixture), `numstat_hostile`, `parses_a_large_numstat_in_time` (100 k, comonad budget), `log_escapes_and_decorations`, `log_subject_and_refs_are_capped`, `log_partial_and_empty`, `branches_for_each_ref`, `remotes_verbose`, `version`, `random_bytes_never_panic` (2 000 pseudo-random byte strings through every parser) |
| `service_suite.rs` (13) | `clean_repo_status`; `modified_staged_untracked_conflicted_tree` (merge conflict); `rename_detection` (`git mv`, similarity 100); `log_paging_with_cursors_100_commits` (37/page, cursors, root commit, memo = 3, limit clamped to 1 000); `diff_numstat_and_diff_text_of_a_20_mib_file_is_binary_without_a_read` (numstat, `BigFile`, payload patch, `maxBytes` cut on a line boundary, > 1 MiB refused); `subdirectory_open_discovers_the_root`; `detached_head_and_bare_repository` (bare: `workdir` null, `status` → `E_IO "must be run in a work tree"`); `non_repo_is_parse_error`; `git_missing_from_path_is_io_error`; `hostile_filenames_round_trip` (newline, quotes, Japanese, tab, backslash, emoji: status, staged diff, quoted `+++` header); `git_output_over_64_mib_is_killed_unsupported` (1 000 commits × 70 KiB message via `git fast-import`, answered in 335 ms, `git` child gone, service survives, subject truncation); `header_budget_pages_a_3000_file_status` (reply < 64 KiB, all 3 000 reachable); `unsupported_ops_and_bad_params_are_structured` (incl. `maxWaitMs` clamp) |
| `watch.rs` (6) | `watch_times_out_with_no_events_and_no_extra_threads` (400 ms → 400.7 ms, threads 3 → 3); `touching_head_is_one_head_event_after_the_debounce` (300.7 ms after the touch, one `head` event); `a_burst_of_50_writes_in_100_ms_is_one_event` (one `workdir` event 423 ms after the first write); `events_are_paged_by_cursor`; `max_wait_zero_is_immediate` (< 100 ms); `cancel_interrupts_a_pending_watch` (`{ cancelled: 1 }`, `E_CANCELLED`, `bump_gen`, serving again) |
| `lifecycle.rs` (4 + 1) | `twenty_cycles_pss_slope_under_64_kib_per_cycle`; `idle_open_5s_burns_no_cpu_and_has_three_threads` (+ the ignored 60 s variant); `eof_exits_0_within_250_ms`; `after_close_no_scode_git_or_git_process_is_left` (3 panels, then no service and no `git` child) |
| lib (12) | `parse` 2, `git::oversized_output_is_killed_fast` (321 ms), `status` 2 (gitublo fixtures), `watch` 4 (`ignore_rules`, `bare_repository_has_no_workdir`, `buffer_is_capped_and_reports_truncation` (300 events → 256 kept, `truncated: true` from cursor 0), `debounce_waits_for_quiet_time`), `service` 3 (`memo_is_bounded_and_dropped_with_the_struct`, `page_fits_the_header_budget`, `no_process_wide_caches_in_src`) |

`why:` the brief's literal `pgrep -f "scode-git"` / `pgrep -f "git -C"` cannot be used as written on
this box: the first also matches the pi agent that runs the tests (its prompt contains the path —
`pgrep -af "services/scode-git"` returned the agent's pid 247078, measured) and the service's `git`
command line is `git --no-optional-locks -C …` (no `git -C` substring). The lifecycle test uses the
anchored patterns `scode-git-[a-z0-9]+-[A-Za-z0-9]{6}/services/scode-git` and `git --no-optional-locks -C`.

## Measured

| What | Observed |
|---|---|
| idle-open 5 s (3 threads, after `open` + `status` + `log`) | ticks 0 → 0, voluntary context switches 6 → 6, threads 3 → 3, no `git` child |
| idle-open 60 s (`--include-ignored`) | ticks 0 → 0, voluntary context switches 6 → 6, threads 3 → 3 |
| 20 × (open → status → log → diff → close) | service PSS before close 6 703–6 826 KiB (≈ 6.6 MiB, flat); slope service **−0.3 KiB/cycle**, host **2.7 KiB/cycle** (host PSS 2 605 → 2 753 KiB over the first cycles, then flat); `threads_alive == 0`, `active == 0` after the last close |
| EOF → exit | exit 0 in **14.0 ms** (direct socketpair spawn, after `open` + `status`) |
| quiet `watch { maxWaitMs: 400 }` | 400.7 ms, no events, no extra thread |
| `.git/HEAD` touched | one `head` event after **300.7 ms** (debounce), watch round trip 450.7 ms incl. the 150 ms pre-touch sleep |
| 50 writes in 124 ms | one `workdir` event **423 ms** after the first write (≈ last write + 300 ms) |
| `cancel` during a 25 s `watch` | `cancel` answered in 0.5 ms, the `watch` returned `E_CANCELLED` 150 ms after it started (≈ 0 ms after the cancel) |
| `git` output > 64 MiB (70.1 MB of log) | `E_UNSUPPORTED` in **335 ms** (lib: 321 ms); `git` child reaped within 2 s; the next `log` answered normally |
| 20 MiB staged file, `diff_text` | `binary: true`, `len: 0`, `sizeBytes: 20971520`, `gitRuns` unchanged, < 2 s (debug build) |
| 3 000 untracked files | first `status` reply < 64 KiB, 501 items, `next: 501`; all 3 000 reachable by cursor |

### Bench (`cargo bench`, release, opt-level 3 + thin LTO; 6 vCPU box, other agents building)

| Bench | fastest | median (p50) | mean | slowest |
|---|---|---|---|---|
| `parse_status_2k_changes_100k_paths` (comonad's reference workload; upstream quotes 34.8 ms for its numstat budget test on an M1 Pro) | 3.99 ms | **4.66 ms** | 4.87 ms | 11.2 ms |
| `parse_log_1k` | 469 µs | **498 µs** | 518 µs | 723 µs |
| `status_end_to_end_10k_files` (one `git status` on a 10 000-file work tree, spawn + parse) | 88.5 ms | **99.6 ms** | 101 ms | 127 ms |

p95 is **not measured**: divan's default table prints fastest/median/mean/slowest only (`--stats` not
run); the p50 above is divan's median of 100 samples.

## Residuals

- **One worker, so a pending `watch` blocks other ops** (host crate semantics, `child::run_concurrent`):
  the host polls `watch` → `status` sequentially or `cancel`s the watch first. A second worker (or
  answering `watch` on the main thread) is a `crates/scode-service` change, out of this worktree's scope.
- **Oversized `git` output does not quarantine the service** (deviation 3): the brief lists "killed,
  `E_UNSUPPORTED`, quarantined"; the `git` child is killed and the reply is `E_UNSUPPORTED`, but the
  service keeps serving (`supervisor.quarantined()` empty) — consistent with `scode-archive`'s bomb
  tests (f1/f7) and the only behaviour the host crate offers: it can fault a service on deadline,
  protocol violation or exit, not "after this reply". The 64 MiB cap bounds memory per request anyway.
- `trusted` is recorded and echoed, not enforced (no hook or config path is exercised by the read-only
  ops used; `GIT_CONFIG_NOSYSTEM=1`, `HOME`-only global config).
- The work tree is watched **one level deep** (gitublo's Linux walk of every folder was refused as
  "hundreds of inotify watches"); changes in nested folders reach the panel on the next `status`/`watch`
  after any other event, or when the host asks. A recursive work-tree watch that skips ignored
  folders through scode-index's ignore index (survey row 9) is the follow-up.
- gix's own `config` auto-writes were not observed (`open` writes nothing; verified only by the
  watcher reporting no event after `open`), but a byte-for-byte `.git` snapshot test (gitublo
  `project_fields_and_no_writes`) was not ported.
- The brief's "53 upstream `#[test]`s as the spec": 20 of the upstream tests are parser/watch tests
  that apply here and are ported or superseded (above); the other 33 are forge/avatar/remote-URL/
  bigfile-index/line-counting tests of modules deliberately not taken.
- `notify` 9.0.0 is **CC0-1.0** (public-domain dedication), not MIT/Apache — recorded in
  `THIRD_PARTY_NOTICES.md`; the root workspace already pins the same crate (`9.0.0-rc.8`, ADR-0010).
