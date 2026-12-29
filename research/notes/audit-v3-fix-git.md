# Audit v3 fix pass — `services/scode-git` (`fix/git`)

| | |
|---|---|
| Status | done — C1, H3 (git side), H5, Improvement #3 and the four git LOWs fixed red-first; one base regression worked around and recorded (follow-up 1) |
| Owner | fix-git subagent (pi `zai/glm-5.4` thinking low, terminal `fix-git`); orchestrator `t1fs` |
| Last updated | 2026-12-24 |
| Depends on | `/home/thragg/cache/audit-opus.md` (C1, H3, H5, IMPROVEMENT 3, Git LOWs), `/home/thragg/cache/audit-fix-orch-prompt.md` §0/§2, `research/notes/core-git.md`, `research/notes/audit-v3-fix-service.md` |
| Branch / worktree | `fix/git` @ `/home/thragg/nsh/scode-wt-fix-git` (cut from `master` `b33cab9` = `daaa30d` + fix/service); 4 commits, no merge |

Verified = run on this box: **git 2.47.3**, Linux 6.12. Owned and touched: `services/scode-git/**` only; nothing under
`docs/`, `specs/tla/`, `references/`, no UI/NSH files; `#![forbid(unsafe_code)]` and `#![deny(missing_docs)]` untouched.

Commands: `bash ~/cache/fix-git-cargo.sh <args>` = the §2 guard (free ≥ 3 GiB, `flock $TMPDIR/cargo-slot-0.lock`,
`CARGO_BUILD_JOBS=2`, `CARGO_TARGET_DIR=$HOME/cache/fix-git-target`, `CARGO_PROFILE_DEV_DEBUG=0`, `TMPDIR=$HOME/cache/tmp`).

**Final gate (whole `services/scode-git` workspace):** `cargo fmt --check` clean · `cargo clippy --all-targets -- -D warnings`
exit 0 (clean for `scode-git`; one `unused_imports` warning comes from the dependency `crates/scode-service`, follow-up 2) ·
`cargo test --no-fail-fast`: **72 passed, 0 failed, 1 ignored** (the pre-existing 60 s idle variant).

| test binary | passed | ignored |
|---|---|---|
| lib unit tests | 17 (+2 new) | 0 |
| `tests/audit_v3.rs` (new) | 10 | 0 |
| `tests/service_suite.rs` | 13 | 0 |
| `tests/parse.rs` | 21 | 0 |
| `tests/watch.rs` | 6 | 0 |
| `tests/lifecycle.rs` | 5 | 1 |

## Findings and fixes

| id | file:line (after) | fix | test | red → green |
|---|---|---|---|---|
| **C1** gate | `src/service.rs:146` (`open`), `:186` (`trusted_mut`); `src/repo.rs:65,90,106,154` | `open { root, trusted }`: untrusted → described by gix only (`repo::open_with(root, false, None)`, no `git` at all, `gitVersion: null`, `trusted: false`); trusted → as before. `status`, `log`, `diff`, `diff_text`, `branches`, `remotes` go through `trusted_mut()` and answer `E_PERMISSION "repository not trusted"` (detail: send `open { root, trusted: true }`); `watch` and the probe need no git. `OpenInfo.git_version` is `Option<String>`. | `tests/audit_v3.rs` `c1_untrusted_open_never_spawns_git_and_data_ops_are_permission_errors` (a spy `git` first on `PATH` appends every invocation to a marker, then execs the real one) | red: `git was spawned before trust: "--no-optional-locks -C …/repo … --version"` (open ran `git --version`) → green: marker absent, 6 ops `E_PERMISSION`, probe `gitRuns 0`; then `open … trusted: true` → `gitVersion "2.47.3"`, `status` ok, marker present, nothing quarantined |
| **C1** hardening | `src/git.rs:68` (`command`), `:79` (`-c log.showSignature=false`), `:263` (`with_overrides`), `:271` (`filter_keys`), `:51` (`is_filter_command`), `:304` (`run_tolerating`); `src/service.rs:155-158` | every invocation passes `-c log.showSignature=false`; a trusted open runs `git config --null --name-only --get-regexp '^filter\.'` (exit 1 = none) and arms the runner with `-c filter.<driver>.<clean\|smudge\|process>=` for every command key (sub-section kept verbatim: `My Driver`, `"a b"`, `a.b` all verified to blank); `required`/other keys left out; keys with control characters are refused. No `safe.bareRepository` (bare repos still open, `detached_head_and_bare_repository` green). | `c1_trusted_repo_with_hostile_config_runs_no_filter_and_no_gpg`: `*.txt filter=evil` with `filter.evil.clean = <script %f>`, a modified tracked `doc.txt`, `gpg.program = <script>`, `log.showSignature=true`, and a commit carrying a `gpgsig` header; runs `status`, `diff`, `diff_text`, `log` | red (gate only, overrides and `showSignature` disabled): `FILTER doc.txt` ×5, `GPG --keyid-format=long --status-fd=1 --verify /tmp/.git_vtag_tmp… -` → green: marker absent, the diff still shows `+changed` / 1 addition, log `subject "signed"`. Note: on git 2.47.3 `git status` did *not* run the filter (the audit's 2.54 did); `diff`, `diff_text` and `log` did |
| **H3** git side | `src/parse.rs:245` (`MAX_IDENTITY = 256`), `:247` (`MAX_PARENTS = 128`), `:254-281` (`parse_log`); `src/model.rs` docs | author and email cut like the subject (`cut_utf8`, char boundary); parents capped at 128 (an octopus merge can name thousands); refs already capped at 64. Branch lists: no change needed on this base — `child::run_concurrent` of `b33cab9` moves an oversized `result` into the frame payload (the fix lives in scode-service); `HEADER_BUDGET` paging kept as the UI page size | `h3_commit_with_a_70_000_byte_author_opens_and_logs` (commit object written by hand: 70 000-byte author *and* email, then a `git clone` of it); `h3_500_branches_list` (501 branches via `update-ref --stdin`, 40 211-byte reply in 45 ms); lib `parse::tests::log_bounds_every_field_of_a_hostile_commit`; `h3_parse_log_cuts_author_email_and_parents` | red: page 1 held **1** commit of 2 with the author kept whole (70 000 bytes; the 60 KiB page budget pushed the rest out); `parse_log` kept 1 000 parents → green: both commits on page 1, author/email ≤ 256 bytes, also after a clone; 501 branches in one reply. The 500-branch test passes on the pre-fix base too (payload path already merged): kept as the regression guard the H3 gate asks for per service |
| **H5** | `src/service.rs:268-280` (`log`), `:124`; `src/watch.rs:92,339,423` (`changes`) | the memo key is `(HEAD resolved with gix::Repository::head_id() for this call, watcher change counter, cursor, limit)`. gix re-reads loose refs and re-checks `packed-refs` on every lookup (gix-ref 0.70 `store/file/find.rs:34,43`); the watcher counter (every raw burst, before the 300 ms debounce) covers ref and index moves that change `%D` decorations | `h5_log_page_is_fresh_after_a_commit` | red: after two commits page 1 still `subject "first"` (key from the HEAD read at open) → green: `third`, `second`; after `checkout -b other HEAD~1`: `second` with `refs ["other"]`; `log_paging_with_cursors_100_commits` still `memo 3` |
| **Improvement #3** | `src/service.rs:201-260` (`status`), `:506` (`status_page`), `:124` | `git status` runs for the `cursor` 0 page only, which stores the `StatusParse` snapshot of this open panel (dropped on `close`); later pages slice it (`status_page` walks the four lists with skip/take; no 100 k-element `Vec<Value>` per page). A new `cursor` 0 call refreshes | `imp3_status_pages_share_one_snapshot` (3 000 files, 30 pages of 100) | red: `git runs 1 → 31` (30 status pages ran `git status` 30 times) → green: `1 → 2`; after two edits a cursor-0 call reports `untracked 3 001`; `header_budget_pages_a_3000_file_status` green |
| LOW paths as patterns | `src/git.rs:71` | `--literal-pathspecs` on every invocation | `low_path_is_literal_not_a_pattern` (`p/[id].tsx`, `p/i.tsx`, `p/ix.tsx`, `p/a*.txt`, `p/abc.txt` all modified; `diff` and `diff_text` per path) | red: `diff p/[id].tsx` → `["p/[id].tsx", "p/i.tsx"]` → green: one file, one `diff --git` per `diff_text`, staged diff of an unmodified literal `0` |
| LOW staged diff size | `src/diff.rs:193` (`blob_size`), `src/service.rs:346-354` | `diff_text` measures what the guard should: staged → `git cat-file -s :path` (deletion staged → `HEAD:path`); work tree → file size (deletion → `HEAD:path`). One `cat-file` per `diff_text`, no diff for a refused file | `low_staged_diff_text_uses_the_index_blob_size` (16.6 MiB text blob staged, work tree file 6 bytes) | red: `{"binary":false,"len":262135,"sizeBytes":6,"truncated":true}` in 563 ms (a 16 MiB patch read and cut) → green: `{"binary":true,"len":0,"sizeBytes":20988890}` in 2.2 ms, 1 git run; work-tree call still `binary false`, `-line 0` present. `service_suite` `…no_read` assertion now `runs_before + 1` (the `cat-file`) |
| LOW linked work trees | `src/watch.rs:111-134` (`classify`, `classify_git_path`), `:161-168`, `:221-232` | a linked work tree also watches its common dir (one level: `packed-refs`, `config`, …) and `common_dir/refs` recursively; the common dir's `HEAD` is the main work tree's → `refs` kind. Main-work-tree classification unchanged (`git_dir == common_dir`) | `low_linked_worktree_sees_common_dir_ref_changes` (panel opened on `git worktree add ../linked`; `git branch extra` and `update-ref refs/remotes/origin/main` in the main repo); lib `watch::tests::linked_worktree_common_dir`, `a_linked_work_tree_watcher_sees_the_common_dir` | red: `events: []` after 5 s (the branch ref lives in the common dir, outside the private git dir) → green: a `refs` event. Note: a commit *inside* the linked work tree was already reported (its reflog sits under `.git/worktrees/<name>/logs/`) — the test was corrected to the real gap |
| LOW stalled read | `src/git.rs:211` (`read_side`), `:173-188` (`pump`) | the read loop checks the deadline and `MAX_OUTPUT` on every iteration (`read_into` + sink replaced by `read_side` writing into `Buffers`); a writer that keeps the pipe full can no longer starve the pump loop | lib `git::tests::a_pipe_that_is_always_full_cannot_escape_the_deadline_or_the_cap` (writer behind a 1 MiB pipe: `F_SETPIPE_SZ`, 1 MiB writes; 300 ms deadline; watchdog kills the writer) | red (old loop): the call never returned; the test binary was **SIGKILLed** (unbounded read, memory growing past the 64 MiB cap that only the pump loop checked) → green: `E_UNSUPPORTED "endless: output too large"` after 75 ms, writer killed. With plain `yes` the old code already stopped at the cap in 92 ms (reads come back short), so the wider pipe is what reproduces it |

Also changed with the red tests: `tests/lifecycle.rs:203` reads replies with `Channel::recv_reply()` and opens `trusted: true`
(the `started` notice of `b33cab9` was read as the reply — follow-up 1 of `audit-v3-fix-service.md`);
`tests/service_suite.rs` `git_missing_from_path_is_io_error` opens `trusted: true` (untrusted open no longer spawns `git`),
`clean_repo_status` expects `gitRuns 3` (`--version` + `config` at open + `status`); the probe (`status` op) gained `changes`.

## Not reproduced / disproved

| finding | proof | code changed? |
|---|---|---|
| C1 detail: "`git status` … ran `filter.x.clean`" | not on this box: with git 2.47.3, `filter.x.clean = <script %f>` + `*.txt filter=x` + a modified tracked file → `git status --porcelain=v2 -z --branch --untracked-files=all` wrote no marker, with or without `filter.x.process` set (scratch experiment `$TMPDIR/gitexp.*`, 3 runs); the work-tree `diff` ran it twice per invocation and `log` (the service's exact `--format`, only once the commit carries a `gpgsig` header) ran `gpg.program`. The audit tested 2.54. The fix covers both; the test asserts the three ops that do reproduce | yes (anyway) |
| H3 "about 450 branches, unpaged" | passes on the pre-fix base of this worktree: the payload-JSON path of `fix/service` (merged in `b33cab9`) already carries the 40 KiB reply; the root cause and its red are in `audit-v3-fix-service.md`. No scode-git code change for this half | no (test only) |
| LOW linked work trees, as literally stated ("miss branch changes") | a commit made *in* the linked work tree did produce a `refs` event pre-fix (`{"index","refs","workdir"}`): its per-worktree reflog under `.git/worktrees/<name>/logs/refs/heads/…` is inside the private git dir, which falls through to `Refs`. The gap is refs written only in the common dir (`git branch`, `fetch`, `packed-refs`) → reproduced, fixed | yes (narrowed) |

## Follow-ups (outside this worktree, or needing a decision)

1. **Regression in `crates/scode-service` `child.rs:464-471` (`send_answer`, from `fix/service`):** for a reply with `pixels: None`
   the frame is built with `Frame::with_json_field(.., "result", ..)` and **`answer.payload` is dropped**. Pre-fix on this base
   `service_suite::diff_numstat_and_diff_text_of_a_20_mib_file_is_binary_without_a_read` failed at `:448` (`len 118`, `pixels`
   empty). Workaround here (commit `6b2f710`): `diff_text` returns the patch as `result.patch` (UTF-8 lossy; large results ride in
   the payload as JSON, the H3 path) and no raw payload — simpler for the UI too. Owner decision: either keep that contract (then
   `docs/ARCHITECTURE-EXTENSIONS.md` §2 C3 "the patch in the frame payload" needs the update I cannot make) or restore raw
   non-pixel payloads in `send_answer` (a non-pixel reply with a non-empty `payload` must keep its result whole in the header) and
   switch `diff_text` back. Any other service sending `Answer { pixels: None, payload: non-empty }` is silently losing its payload today.
2. **`crates/scode-service/src/supervisor.rs:31`** imports `AtomicU8` that only `cfg(test)` uses (`:1026`): `unused_imports`
   warning whenever the crate is built as a dependency (every `cargo test`/`clippy` of the services prints it). Not fatal for
   `-D warnings` (dependency), but it should be `#[cfg(test)] use` — fix-service's file.
3. **Trust UX (host/UI, not in this repo yet):** `open` without `trusted` now answers `gitVersion: null` and data ops return
   `E_PERMISSION`; the host must show the trust prompt and re-send `open { root, trusted: true }` (it replaces the open panel).
   `docs/ARCHITECTURE-EXTENSIONS.md` §2 C3 / `research/notes/core-git.md:181` ("recorded, not enforced") should say so.
4. **Filter overrides are enumerated at open.** A config written after a trusted open (a `Config` watch event) is not re-blanked
   until the next `open`. Re-running `git config` per invocation would double the git runs; a cheap exact signal would be the
   watcher's `Config` event clearing the overrides — left out for the host to decide (re-open on `config`).
5. **Not done:** the audit's `Git` row item "staged diffs use the worktree size" is fixed for `diff_text` only (the guard); the
   `diff` list (`--numstat`) never reads file content, so it needs no size. `core-git.md` residuals (one-level work-tree watch)
   unchanged.
